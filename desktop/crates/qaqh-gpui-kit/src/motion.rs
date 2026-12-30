//! GPU 物理动效引擎(DESIGN LAW v3.0 · v5.0.0):
//! 接入 gpui_kit::base::motion 的 Spring / Presence / MotionReveal / Stagger / Keyframes,
//! 全链受 MotionLevel(流畅物理 / 精简动效 / 零动效)与系统 reduce_motion() 门控,静止态零帧请求。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{
    Easing, Keyframe, Keyframes, MotionReveal, Presence, PresenceSample, SignedDuration, Spring,
    Stagger, StaggerOrigin, Timing, Transition, TransitionId, animate_keyframes, spring,
    transition_with_status,
};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Bounds, Div, ElementId, FontWeight, Hsla, Pixels, Radians,
    SharedString, SpringAnimation, SpringConfig, Window, canvas, div, linear_color_stop,
    linear_gradient, px,
};

use crate::settings::MotionLevel;
use crate::theme::Palette;

/// 面板展开/收折物理弹簧(侧栏 / 右侧 Inspector)。
pub const SPRING_PANEL: SpringConfig = SpringConfig::new(260.0, 30.0, 1.0);

/// 轻量交互弹跳曲线。
pub const SPRING_SNAPPY: SpringConfig = SpringConfig::new(380.0, 34.0, 1.0);

/// 折叠箭头旋转弹簧(0° ↔ 90°)。
pub const SPRING_CHEVRON: SpringConfig = SpringConfig::new(400.0, 32.0, 1.0);

/// 抽屉/面板像素宽度弹簧策略(快速响应,几乎无过冲,半像素收敛)。
pub fn spring_panel_policy() -> Spring {
    Spring::new(Duration::from_millis(260))
        .with_damping(0.94)
        .with_epsilon(0.5)
}

/// Overview 抽屉默认占舞台宽度比例（黄金分割 `1/φ ≈ 0.618`，对话区 `38.2%` : 概览区 `61.8%`）。
pub const DEFAULT_OVERVIEW_RATIO: f32 = 0.618;
pub const MIN_OVERVIEW_RATIO: f32 = 0.25;
pub const MAX_OVERVIEW_RATIO: f32 = 0.78;
pub const MIN_OVERVIEW_WIDTH: f32 = 320.0;
pub const MIN_CHAT_WIDTH: f32 = 280.0;

pub struct SplitDrawerSample {
    pub full_width: f32,
    pub animated_width: f32,
    pub card_width: f32,
}

/// 将期望的 Overview 宽度钳位在可用舞台宽度内（同时保证对话区与概览区最小可读宽度）。
pub fn clamp_overview_width(desired_width: f32, available_width: f32) -> f32 {
    let available = available_width.max(MIN_OVERVIEW_WIDTH);
    let max_width = (available - MIN_CHAT_WIDTH).max(MIN_OVERVIEW_WIDTH);
    desired_width.round().clamp(MIN_OVERVIEW_WIDTH, max_width)
}

/// 根据指针位置计算并钳位 Overview 比例（`0.25..=0.78`，并受像素级最小宽约束）。
pub fn clamp_overview_ratio(desired_width: f32, available_width: f32) -> f32 {
    let available = available_width.max(MIN_OVERVIEW_WIDTH);
    let width = clamp_overview_width(desired_width, available);
    (width / available).clamp(MIN_OVERVIEW_RATIO, MAX_OVERVIEW_RATIO)
}

/// 采样左右二分侧边抽屉的物理宽度(与左侧工作区列表共用 `spring_panel_policy`)。
/// 每帧必须无条件调用以保持 `0.0` 初值锚定;完全收起后返回 `None`。
pub fn sample_split_drawer(
    id: impl Into<TransitionId>,
    open: bool,
    sibling_open: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<SplitDrawerSample> {
    let viewport_w = f32::from(window.viewport_size().width);
    let available = (viewport_w - 16.0).max(MIN_OVERVIEW_WIDTH);
    let fraction = if sibling_open { 0.36 } else { 0.52 };
    sample_split_drawer_inner(id, open, available, fraction, false, window, cx)
}

/// 采样 Overview 抽屉宽度：默认使用黄金分割比例，拖拽中直跟指针（零弹簧滞后）。
#[allow(clippy::too_many_arguments)]
pub fn sample_overview_drawer(
    id: impl Into<TransitionId>,
    open: bool,
    sibling_open: bool,
    preferred_ratio: Option<f32>,
    dragging: bool,
    container_width: Option<f32>,
    window: &mut Window,
    cx: &mut App,
) -> Option<SplitDrawerSample> {
    let fallback_w = (f32::from(window.viewport_size().width) - 16.0).max(MIN_OVERVIEW_WIDTH);
    let available = container_width
        .filter(|w| w.is_finite() && *w >= MIN_OVERVIEW_WIDTH)
        .unwrap_or(fallback_w);
    let fraction = if sibling_open {
        0.36
    } else {
        preferred_ratio
            .filter(|r| r.is_finite())
            .map(|r| r.clamp(MIN_OVERVIEW_RATIO, MAX_OVERVIEW_RATIO))
            .unwrap_or(DEFAULT_OVERVIEW_RATIO)
    };
    sample_split_drawer_inner(id, open, available, fraction, dragging, window, cx)
}

fn sample_split_drawer_inner(
    id: impl Into<TransitionId>,
    open: bool,
    available: f32,
    fraction: f32,
    immediate: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<SplitDrawerSample> {
    let full_width = clamp_overview_width(available * fraction, available);
    let target_width = if open { full_width } else { 0.0 };
    let policy = if immediate {
        spring_panel_policy().with_travel(false)
    } else {
        spring_panel_policy()
    };
    let animated_width = spring_f32(id, target_width, policy, window, cx).max(0.0);
    if !open && animated_width <= 0.5 {
        return None;
    }
    Some(SplitDrawerSample {
        full_width,
        animated_width,
        card_width: (full_width - 8.0).max(280.0),
    })
}

/// 包装右侧二分抽屉卡片:外层裁切与淡入淡出,内层锁定目标宽免除文本重排并叠加 16px 平滑滑入。
pub fn wrap_split_drawer(sample: SplitDrawerSample, card: AnyElement, cx: &App) -> Div {
    let ratio = (sample.animated_width / sample.full_width).clamp(0.0, 1.0);
    let gutter = if effective_motion(cx) == MotionLevel::Full {
        8.0 + (1.0 - ratio) * 16.0
    } else {
        8.0
    };
    div()
        .h_full()
        .min_h_0()
        .w(px(sample.animated_width))
        .max_w(gpui_kit::relative(0.80))
        .opacity(ratio)
        .flex_shrink_0()
        .overflow_hidden()
        .child(
            div()
                .w(px(sample.full_width))
                .h_full()
                .min_h_0()
                .pl(px(gutter))
                .flex_shrink_0()
                .child(card),
        )
}

/// 手风琴/折叠内容归一化(0..1)弹簧策略。
pub fn spring_reveal_policy() -> Spring {
    Spring::new(Duration::from_millis(210))
        .with_damping(0.95)
        .with_epsilon(0.004)
}

/// 浮层与模态容器弹簧策略。
pub fn spring_modal_policy() -> Spring {
    Spring::new(Duration::from_millis(220))
        .with_damping(0.90)
        .with_epsilon(0.003)
}

/// 解析当前生效的动效档位:系统 reduce_motion 优先级最高。
pub fn effective_motion(cx: &App) -> MotionLevel {
    if cx.reduce_motion() {
        MotionLevel::Off
    } else {
        crate::settings::get(cx).appearance.motion_level
    }
}

/// 速度连续可中途折返的浮点弹簧插值:
/// - Full: gpui-base 物理积分(静止后零帧请求);
/// - Reduced: 110ms 轻柔 EaseOut 过渡;
/// - Off: 瞬切(同步停掉弹簧旅行态防切换回来时跳变)。
pub fn spring_f32(
    id: impl Into<TransitionId>,
    target: f32,
    policy: Spring,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    match effective_motion(cx) {
        MotionLevel::Full => spring(id, target, policy, window, cx),
        MotionLevel::Reduced => {
            let policy = Transition::new(Duration::from_millis(110)).easing(Easing::EaseOut);
            transition_with_status(id, target, policy, window, cx).value
        }
        MotionLevel::Off => spring(id, target, policy.with_travel(false), window, cx),
    }
}

/// 与 `gpui-component` `MotionTokens::easing_enter` 对齐的指数级减速入场曲线。
pub fn ease_enter() -> Easing {
    Easing::CubicBezier {
        x1: 0.16,
        y1: 1.0,
        x2: 0.3,
        y2: 1.0,
    }
}

/// 当前动效档位下是否开启滚动边界弹性回弹（Full 开启，Reduced/Off 关闭）。
pub fn scroll_bounce_enabled(cx: &App) -> bool {
    effective_motion(cx) == MotionLevel::Full
}

/// 浮层/模态窗真实进退场采样(支持退出播完再卸载 & 半途反向打断)。
pub fn presence_overlay(
    id: impl Into<TransitionId>,
    open: bool,
    duration_ms: u64,
    window: &mut Window,
    cx: &mut App,
) -> PresenceSample {
    let transition = match effective_motion(cx) {
        MotionLevel::Off => Transition::new(Duration::ZERO),
        MotionLevel::Reduced => {
            Transition::new(Duration::from_millis((duration_ms / 2).max(60))).easing(Easing::EaseOut)
        }
        MotionLevel::Full => Transition::new(Duration::from_millis(duration_ms)).easing(ease_enter()),
    };
    Presence::new(id, open)
        .transition(transition)
        .sample(window, cx)
}

/// 实测高度裁切 + 淡入淡出平滑手风琴:
/// 收起稳定后返回 None(彻底卸载子树,零布局绘制成本)。
pub fn accordion_reveal(
    id: impl Into<ElementId> + Clone,
    open: bool,
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce(&mut App) -> AnyElement,
) -> Option<AnyElement> {
    let elem_id: ElementId = id.into();
    let progress = spring_f32(
        (elem_id.clone(), "reveal"),
        if open { 1.0 } else { 0.0 },
        spring_reveal_policy(),
        window,
        cx,
    )
    .clamp(0.0, 1.0);
    if !open && progress <= 0.004 {
        return None;
    }
    let content = build(cx);
    if progress >= 0.999 {
        return Some(
            div()
                .flex_shrink_0()
                .w_full()
                .child(content)
                .into_any_element(),
        );
    }
    let wrapped = div().w_full().opacity(progress).child(content).into_any_element();
    Some(
        div()
            .flex_shrink_0()
            .w_full()
            .child(MotionReveal::new(elem_id, progress, wrapped))
            .into_any_element(),
    )
}

/// 0° ↔ 90° 物理弹簧折叠指示箭头(ChevronRight)。
pub fn spring_chevron(
    id: impl Into<ElementId>,
    expanded: bool,
    color: Hsla,
    animate: bool,
) -> AnyElement {
    let target = if expanded {
        std::f32::consts::FRAC_PI_2
    } else {
        0.0
    };
    let icon = Icon::new(IconName::ChevronRight)
        .with_size(Size::XSmall)
        .text_color(color);
    if animate {
        icon.with_spring(
            id.into(),
            SpringAnimation::new(SPRING_CHEVRON).to(target),
            |icon, rad| icon.rotate(Radians(rad)),
        )
        .into_any_element()
    } else {
        icon.rotate(Radians(target)).into_any_element()
    }
}

/// 错峰级联滑入动效(32ms 间隔,用于列表/建议卡片首次显现)。
pub fn stagger_enter(
    id: impl Into<TransitionId>,
    index: usize,
    count: usize,
    child: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if effective_motion(cx) != MotionLevel::Full {
        return child;
    }
    let delay = Stagger::new(Duration::from_millis(32), StaggerOrigin::First).delay(index, count);
    let keyframes = Keyframes::try_new([
        Keyframe::new(0.0, 0.0_f32),
        Keyframe::new(1.0, 1.0_f32),
    ])
    .expect("valid stagger keyframes");
    let timing = Timing::new(Duration::from_millis(200))
        .delay(SignedDuration::positive(delay))
        .ease(ease_enter());
    let p = animate_keyframes(id, &keyframes, timing, window, cx).value;
    if p >= 0.999 {
        child
    } else {
        div()
            .w_full()
            .mt(px(8.0 * (1.0 - p)))
            .opacity(p)
            .child(child)
            .into_any_element()
    }
}

fn enter_progress(
    id: impl Into<TransitionId>,
    window: &mut Window,
    cx: &mut App,
) -> Option<(f32, f32)> {
    let duration_ms = match effective_motion(cx) {
        MotionLevel::Off => return None,
        MotionLevel::Reduced => 90,
        MotionLevel::Full => 160,
    };
    let keyframes = Keyframes::try_new([
        Keyframe::new(0.0, 0.0_f32),
        Keyframe::new(1.0, 1.0_f32),
    ])
    .expect("valid page keyframes");
    let timing = Timing::new(Duration::from_millis(duration_ms)).ease(ease_enter());
    let p = animate_keyframes(id, &keyframes, timing, window, cx).value;
    if p >= 0.999 {
        return None;
    }
    let shift = if effective_motion(cx) == MotionLevel::Reduced {
        0.0
    } else {
        6.0 * (1.0 - p)
    };
    Some((p, shift))
}

/// 流式新落位段落的极轻淡入 + 微上浮(130ms EaseOut,仅首次显现播一次,静止零帧请求)。
pub fn paragraph_enter(
    id: impl Into<TransitionId>,
    child: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let duration_ms = match effective_motion(cx) {
        MotionLevel::Off => return child,
        MotionLevel::Reduced => 80,
        MotionLevel::Full => 130,
    };
    let keyframes = Keyframes::try_new([
        Keyframe::new(0.0, 0.0_f32),
        Keyframe::new(1.0, 1.0_f32),
    ])
    .expect("valid paragraph keyframes");
    let timing = Timing::new(Duration::from_millis(duration_ms)).ease(ease_enter());
    let p = animate_keyframes(id, &keyframes, timing, window, cx).value;
    if p >= 0.999 {
        return child;
    }
    let opacity = 0.25 + 0.75 * p;
    let shift = if effective_motion(cx) == MotionLevel::Reduced {
        0.0
    } else {
        3.0 * (1.0 - p)
    };
    div()
        .w_full()
        .mt(px(shift))
        .opacity(opacity)
        .child(child)
        .into_any_element()
}

/// 页面切换轻微滑入 + 淡入(160ms EaseOut,保持 flex-1 全尺寸占位)。
pub fn page_enter(
    id: impl Into<TransitionId>,
    child: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some((p, shift)) = enter_progress(id, window, cx) else {
        return child;
    };
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .mt(px(shift))
        .opacity(p)
        .child(child)
        .into_any_element()
}

/// 滚动内容轻微滑入 + 淡入(160ms EaseOut,不限制纵向高度)。
pub fn scroll_enter(
    id: impl Into<TransitionId>,
    constrain_width: bool,
    child: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some((p, shift)) = enter_progress(id, window, cx) else {
        return child;
    };
    let wrapper = if constrain_width {
        div().w_full().min_w_0()
    } else {
        div().min_w_full()
    };
    wrapper
        .mt(px(shift))
        .opacity(p)
        .child(child)
        .into_any_element()
}

/// 标签条各按钮与宿主条的上一帧窗口矩形。弹簧目标取二者之差,首帧无测量则不画滑块。
#[derive(Clone, Default)]
pub struct TabSlots {
    inner: Rc<RefCell<TabSlotState>>,
}

#[derive(Default)]
struct TabSlotState {
    host: Option<Bounds<Pixels>>,
    slots: Vec<Option<Bounds<Pixels>>>,
    primed: bool,
}

/// 一次标签切换的方向与代际。`dir == 0` 表示还没切过,内容不播入场。
#[derive(Clone, Default)]
pub struct TabSwitch {
    pub epoch: u64,
    pub dir: i32,
    pub slots: TabSlots,
}

impl TabSwitch {
    pub fn note(&mut self, from: i32, to: i32) {
        if from == to {
            return;
        }
        self.dir = (to - from).signum();
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// 滑块当前几何(相对标签条内容盒,单位 px)。
#[derive(Clone, Copy, Debug)]
pub struct TabThumbSample {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl TabSlots {
    pub fn record_host(&self, bounds: Bounds<Pixels>) {
        self.inner.borrow_mut().host = Some(bounds);
    }

    pub fn record_slot(&self, index: usize, bounds: Bounds<Pixels>) {
        let mut state = self.inner.borrow_mut();
        if state.slots.len() <= index {
            state.slots.resize_with(index + 1, || None);
        }
        state.slots[index] = Some(bounds);
    }

    pub fn local(&self, index: usize) -> Option<TabThumbSample> {
        let state = self.inner.borrow();
        let host = state.host?;
        let slot = state.slots.get(index).copied().flatten()?;
        let sample = local_thumb(host, slot);
        (sample.width >= 1.0 && sample.height >= 1.0).then_some(sample)
    }

    fn arm_snap(&self) -> bool {
        let mut state = self.inner.borrow_mut();
        if state.primed {
            false
        } else {
            state.primed = true;
            true
        }
    }
}

pub fn local_thumb(host: Bounds<Pixels>, slot: Bounds<Pixels>) -> TabThumbSample {
    TabThumbSample {
        x: f32::from(slot.origin.x - host.origin.x),
        y: f32::from(slot.origin.y - host.origin.y),
        width: f32::from(slot.size.width),
        height: f32::from(slot.size.height),
    }
}

fn spring_thumb_policy() -> Spring {
    Spring::new(Duration::from_millis(180))
        .with_damping(0.92)
        .with_epsilon(0.5)
}

fn thumb_axis(
    motion_id: &str,
    axis: &str,
    target: f32,
    snap: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let policy = if snap {
        spring_thumb_policy().with_travel(false)
    } else {
        spring_thumb_policy()
    };
    spring_f32(format!("{motion_id}-{axis}"), target, policy, window, cx)
}

/// 采样选中滑块。测量未就绪时返回 `None`(调用方继续用静态抬起底)。
/// 首次量到直接落位,之后改索引或宽度走弹簧,停稳零帧。
pub fn sample_tab_thumb(
    motion_id: &'static str,
    slots: &TabSlots,
    index: usize,
    window: &mut Window,
    cx: &mut App,
) -> Option<TabThumbSample> {
    let target = slots.local(index)?;
    let snap = slots.arm_snap();
    Some(TabThumbSample {
        x: thumb_axis(motion_id, "x", target.x, snap, window, cx),
        y: thumb_axis(motion_id, "y", target.y, snap, window, cx),
        width: thumb_axis(motion_id, "w", target.width, snap, window, cx),
        height: thumb_axis(motion_id, "h", target.height, snap, window, cx),
    })
}

pub fn tab_host_probe(slots: TabSlots) -> AnyElement {
    canvas(
        move |bounds, _, _| slots.record_host(bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub fn tab_slot_probe(slots: TabSlots, index: usize) -> AnyElement {
    canvas(
        move |bounds, _, _| slots.record_slot(index, bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// 标签内容入场:仅新树淡入,水平 8px,不交叉溶解。`direction == 0` 或零动效时原样返回。
/// `fill` 为真时包装层占满剩余高度(概览抽屉);否则只撑内容宽(滚动页)。
pub fn tab_enter(
    id: impl Into<TransitionId>,
    direction: i32,
    fill: bool,
    child: AnyElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if direction == 0 || effective_motion(cx) == MotionLevel::Off {
        return child;
    }
    let duration_ms = match effective_motion(cx) {
        MotionLevel::Reduced => 90,
        MotionLevel::Full => 160,
        MotionLevel::Off => return child,
    };
    let keyframes = Keyframes::try_new([
        Keyframe::new(0.0, 0.0_f32),
        Keyframe::new(1.0, 1.0_f32),
    ])
    .expect("valid tab keyframes");
    let timing = Timing::new(Duration::from_millis(duration_ms)).ease(ease_enter());
    let progress = animate_keyframes(id, &keyframes, timing, window, cx).value;
    if progress >= 0.999 {
        return child;
    }
    let travel = if effective_motion(cx) == MotionLevel::Reduced {
        0.0
    } else {
        8.0
    };
    let shift = travel * (1.0 - progress) * (direction.signum() as f32);
    let mut frame = div().w_full().min_w_0().ml(px(shift)).opacity(progress);
    if fill {
        frame = frame.flex_1().min_h_0().flex().flex_col();
    }
    frame.child(child).into_any_element()
}

/// 0..1 往返正弦呼吸曲线。
pub fn pulse_easing(t: f32) -> f32 {
    0.5 - 0.5 * (t * std::f32::consts::TAU).cos()
}

/// 侧栏运行中旋转图标的墙钟相位周期（900ms 一圈），由 8Hz 低频脉冲驱动，
/// 彻底避免 `Animation::repeat()` 触发整窗 192~240Hz 空载重绘。
const LIVE_SPINNER_CYCLE: Duration = Duration::from_millis(900);

/// 墙钟相位对应的旋转弧度（`0..TAU`）。
pub fn live_spinner_angle() -> f32 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let elapsed = EPOCH.get_or_init(std::time::Instant::now).elapsed();
    let phase = (elapsed.as_secs_f32() / LIVE_SPINNER_CYCLE.as_secs_f32()).fract();
    phase * std::f32::consts::TAU
}

/// 低开销活体旋转指示图标（无无限 `Animation::repeat()`，由 8Hz ticker 统一驱动）。
pub fn live_spinner_icon(color: Hsla, animate: bool) -> AnyElement {
    let icon = Icon::new(IconName::LoaderCircle)
        .with_size(Size::XSmall)
        .text_color(color);
    if animate {
        icon.rotate(Radians(live_spinner_angle())).into_any_element()
    } else {
        icon.into_any_element()
    }
}

/// 短时异步加载骨架屏（仅限拉取列表/详情的瞬态等待期使用，数据到达即卸载；
/// `MotionLevel::Off` 下退化为静态占位条，零帧请求）。
pub fn skeleton_lines(widths: &[f32], t: &Palette, cx: &App) -> Div {
    let animate = effective_motion(cx) != MotionLevel::Off;
    let mut col = div().w_full().flex().flex_col().gap_2();
    for (idx, &w) in widths.iter().enumerate() {
        let bar: AnyElement = if animate {
            let mut sk = Skeleton::new().h(px(12.)).rounded(px(6.)).w(gpui_kit::relative(w.clamp(0.15, 1.0)));
            if idx % 2 == 1 {
                sk = sk.secondary();
            }
            sk.into_any_element()
        } else {
            div()
                .h(px(12.))
                .rounded(px(6.))
                .w(gpui_kit::relative(w.clamp(0.15, 1.0)))
                .bg(t.surface_subtle)
                .into_any_element()
        };
        col = col.child(bar);
    }
    col
}

/// 呼吸光点的一个来回。
const LIVE_DOT_CYCLE: Duration = Duration::from_millis(1400);

/// 呼吸相位对应的外圈不透明度(`0.10..0.40`)。
///
/// 相位按墙钟推进、由 `qaqh-gpui` 的 8Hz 脉冲 ticker 触发重绘;
/// 不再用无限 `Animation::repeat()`——后者会让整窗按合成器节奏无休止重绘,
/// 实测空载即 192~204 presents/s、常驻 58~61% 单核,正文一长就把
/// 240Hz 的 4.17ms 预算挤成 60fps。
pub fn live_dot_pulse() -> f32 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let elapsed = EPOCH.get_or_init(std::time::Instant::now).elapsed();
    let phase = (elapsed.as_secs_f32() / LIVE_DOT_CYCLE.as_secs_f32()).fract();
    0.10 + 0.30 * pulse_easing(phase)
}

/// 状态光点:固定 12px 占位免布局抖动;active 时外圈柔和呼吸扩散,静止态纯圆点。
///
/// 呼吸节奏交给 [`live_dot_pulse`] 的墙钟相位 + 低频脉冲,因此整窗只在
/// 脉冲 tick 时重绘一次;`MotionLevel::Off` 的调用方传 `active = false` 即成静态点。
pub fn live_dot(color: Hsla, active: bool) -> AnyElement {
    let dot = div().size(px(6.)).rounded_full().bg(color);
    let container = div()
        .relative()
        .flex_shrink_0()
        .size(px(12.))
        .flex()
        .items_center()
        .justify_center();
    if active {
        container
            .child(
                div()
                    .absolute()
                    .size(px(12.))
                    .rounded_full()
                    .bg(color)
                    .opacity(live_dot_pulse()),
            )
            .child(dot)
            .into_any_element()
    } else {
        container.child(dot).into_any_element()
    }
}

/// GPU 扫光态文案(思考中 / 流式参数生成 / 流式回复尾部)。
pub fn shimmer_label(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    t: &Palette,
) -> AnyElement {
    ShimmerText::new(text.into())
        .id(id.into())
        .duration(Duration::from_millis(1800))
        .highlight_color(t.text)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.dim)
        .into_any_element()
}

/// 顶部渐隐过渡层:覆盖于有限高度滚动视窗上缘,让旧轨迹柔和淡入舞台背景。
/// 当舞台色为半透明(启用了分层背景贴图)时跳过同色渐变叠加,避免产生二次 alpha 暗带与分界线。
pub fn top_fade_mask(stage_color: Hsla, height_px: f32) -> Div {
    let base = div().h(px(height_px)).w_full();
    if stage_color.a < 0.999 {
        return base;
    }
    base.bg(linear_gradient(
        0.,
        linear_color_stop(crate::kit::soft(stage_color, 0.0), 0.0),
        linear_color_stop(stage_color, 1.0),
    ))
}

/// 底部渐隐过渡层:覆盖于时间线视口底缘,让滚动文本柔和沉入悬浮 Composer 后方。
/// 当舞台色为半透明(启用了分层背景贴图)时跳过同色渐变叠加,避免产生二次 alpha 暗带与分界线。
pub fn bottom_fade_mask(stage_color: Hsla, height_px: f32) -> Div {
    let base = div().h(px(height_px)).w_full();
    if stage_color.a < 0.999 {
        return base;
    }
    base.bg(linear_gradient(
        180.,
        linear_color_stop(crate::kit::soft(stage_color, 0.0), 0.0),
        linear_color_stop(stage_color, 1.0),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    #[test]
    fn clamp_overview_width_and_ratio_respect_min_bounds() {
        // 1000px 舞台下黄金分割约为 618px，对话区剩 382px >= 280px。
        assert_eq!(clamp_overview_width(1000.0 * DEFAULT_OVERVIEW_RATIO, 1000.0), 618.0);
        // 过窄或过宽都被钳位，防止任一侧塌陷。
        assert_eq!(clamp_overview_width(80.0, 1000.0), MIN_OVERVIEW_WIDTH);
        assert_eq!(clamp_overview_width(980.0, 1000.0), 720.0);
        assert!((clamp_overview_ratio(980.0, 1000.0) - 0.72).abs() < 1e-4);
        assert!((clamp_overview_ratio(10.0, 1000.0) - 0.32).abs() < 1e-4);
        // 极窄视口下仍保底 MIN_OVERVIEW_WIDTH。
        assert_eq!(clamp_overview_width(400.0, 400.0), MIN_OVERVIEW_WIDTH);
    }

    #[test]
    fn tab_switch_note_tracks_direction_and_generation() {
        let mut switch = TabSwitch::default();
        switch.note(1, 1);
        assert_eq!((switch.epoch, switch.dir), (0, 0));
        switch.note(0, 3);
        assert_eq!((switch.epoch, switch.dir), (1, 1));
        switch.note(3, 1);
        assert_eq!((switch.epoch, switch.dir), (2, -1));
    }

    #[test]
    fn local_thumb_is_slot_relative_to_host() {
        let host = Bounds::new(point(px(10.), px(20.)), size(px(200.), px(40.)));
        let slot = Bounds::new(point(px(18.), px(24.)), size(px(40.), px(22.)));
        let sample = local_thumb(host, slot);
        assert_eq!((sample.x, sample.y, sample.width, sample.height), (8.0, 4.0, 40.0, 22.0));
    }
}
