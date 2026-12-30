//! 视觉原语层(DESIGN LAW v2.0):七档圆角梯级 / 四级光学阴影 / 舞台岛 / 卡片 / 胶囊 / 分段控件。

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::{Alert, AlertVariant};
use gpui_kit::component::badge::Badge;
use gpui_kit::component::breadcrumb::{Breadcrumb, BreadcrumbItem};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::empty::{
    Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle,
};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::progress::ProgressCircle;
use gpui_kit::component::tag::{Tag, TagVariant};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BoxShadow, ClickEvent, Div, FontWeight, Hsla, InteractiveElement, IntoElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, linear_color_stop,
    linear_gradient, px,
};
use gpui_kit::{Role, TestSupportExt as _};

use crate::motion::{self, TabSlots, TabThumbSample};
use crate::theme::Palette;

/// 圆角体系(v2.0):温润连续圆角梯级。
pub const RADIUS_STAGE: f32 = 18.0;
pub const RADIUS_COMPOSER: f32 = 18.0;
pub const RADIUS_BUBBLE: f32 = 16.0;
pub const RADIUS_CARD: f32 = 14.0;
pub const RADIUS_POPOVER: f32 = 12.0;
pub const RADIUS_CONTROL: f32 = 10.0;
pub const RADIUS_CHIP: f32 = 8.0;
/// MD3E 底部停靠授权卡外圆角。
pub const RADIUS_SHEET: f32 = 24.0;
/// MD3E 徽章方圆角。
pub const RADIUS_BADGE: f32 = 14.0;
/// MD3E 连体胶囊外端圆角(与按钮高度匹配,避免过圆裁剪)。
pub const RADIUS_PILL_OUTER: f32 = 18.0;
/// MD3E 连体胶囊内接缝圆角。
pub const RADIUS_PILL_INNER: f32 = 6.0;
/// 授权槽宽/窄自适应断点(与 Git 抽屉保持一致)。
pub const CONSENT_WIDE_BREAKPOINT: f32 = 480.0;

/// 同色相透明变体。
pub fn soft(color: Hsla, alpha: f32) -> Hsla {
    Hsla { a: alpha, ..color }
}

/// L1 悬浮舞台岛投影(轻柔层次影 + 顶部镜面内高光线)。
pub fn shadow_stage(t: &Palette) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(4.), t.shadow_ink)
            .blur_radius(px(14.))
            .spread_radius(px(-4.)),
        BoxShadow::new(px(0.), px(1.), soft(t.shadow_ink, t.shadow_ink.a * 0.7))
            .blur_radius(px(3.)),
        BoxShadow::new(px(0.), px(1.), t.specular).inset(),
    ]
}

/// 悬浮 Composer 投影;active(运行中/聚焦态)时叠加柔和中性外环。
pub fn shadow_composer(t: &Palette, active: bool) -> Vec<BoxShadow> {
    let mut shadows = vec![
        BoxShadow::new(px(0.), px(6.), t.shadow_ink)
            .blur_radius(px(16.))
            .spread_radius(px(-6.)),
        BoxShadow::new(px(0.), px(1.), soft(t.shadow_ink, t.shadow_ink.a * 0.6))
            .blur_radius(px(4.)),
    ];
    if active {
        shadows.push(
            BoxShadow::new(px(0.), px(0.), soft(t.accent, 0.22))
                .blur_radius(px(0.))
                .spread_radius(px(1.5)),
        );
    }
    shadows
}

/// L2 卡片/选中胶囊微抬升投影。
pub fn shadow_card(t: &Palette) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(1.), soft(t.shadow_ink, t.shadow_ink.a * 0.75))
            .blur_radius(px(5.))
            .spread_radius(px(-2.)),
        BoxShadow::new(px(0.), px(1.), t.specular).inset(),
    ]
}

/// L3 浮层 Popover / 模态窗 / 右键菜单投影。
pub fn shadow_popover(t: &Palette) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(10.), t.shadow_ink)
            .blur_radius(px(22.))
            .spread_radius(px(-4.)),
        BoxShadow::new(px(0.), px(2.), soft(t.shadow_ink, t.shadow_ink.a * 0.8))
            .blur_radius(px(6.)),
    ]
}

/// L1 悬浮圆角舞台岛(主对话 / Inspector / 代码 / 终端岛共用)。
pub fn stage_surface(t: &Palette) -> Div {
    div()
        .rounded(px(RADIUS_STAGE))
        .bg(t.stage)
        .border_1()
        .border_color(t.border_subtle)
        .shadow(shadow_stage(t))
        .overflow_hidden()
}

/// L2 圆角卡片容器（不透明态叠加极轻顶光渐变，消除纯平色块感）。
pub fn card(t: &Palette) -> Div {
    let base = div()
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(t.border_subtle)
        .shadow(shadow_card(t));
    if t.card.a >= 0.999 {
        let top = Hsla {
            l: (t.card.l + if t.bg.l > 0.5 { 0.012 } else { 0.018 }).clamp(0.0, 1.0),
            ..t.card
        };
        base.bg(linear_gradient(
            180.0,
            linear_color_stop(top, 0.0),
            linear_color_stop(t.card, 1.0),
        ))
    } else {
        base.bg(t.card)
    }
}

/// 带舒适内边距的内容卡。
pub fn card_padded(t: &Palette) -> Div {
    card(t).p_4()
}

/// 小节标题:清晰可读的字重与次级色阶。
pub fn section_label(label: &str, t: &Palette) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.dim)
        .child(SharedString::from(label.to_owned()))
}

/// 状态 pill:彩点 + 文字 + 柔和全圆胶囊。
pub fn pill(label: &str, color: Hsla, _t: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_0p5()
        .rounded_full()
        .bg(soft(color, 0.12))
        .child(div().size_1p5().rounded_full().bg(color))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(SharedString::from(label.to_owned())),
        )
}

/// 幽灵 chip:透明底,hover 面层浮现;active 态软底 accent。
pub fn ghost_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    tone: Hsla,
    t: &Palette,
    listener: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> gpui_kit::Stateful<Div> {
    div()
        .id(id.into())
        .px_2p5()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(active, |chip| chip.bg(t.accent_soft).text_color(t.accent))
        .when(!active, |chip| {
            chip.text_color(tone).hover(|style| style.bg(t.hover))
        })
        .on_click(listener)
        .child(label.into())
}

/// 按钮四级:Primary 主操作 / Soft 次主 / Ghost 普通 / Danger 破坏性。
#[derive(Clone, Copy)]
pub enum BtnKind {
    Primary,
    Soft,
    Ghost,
    Danger,
}

/// 统一圆角按钮入口(gpui-component Button 承担焦点/按压/禁用态)。
pub fn button(
    cx: &gpui_kit::App,
    kind: BtnKind,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &Palette,
    listener: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let button = Button::new(id.into())
        .with_size(Size::Small)
        .rounded(ButtonRounded::Size(px(RADIUS_CONTROL)))
        .label(label);
    let button = match kind {
        BtnKind::Primary => button.primary(),
        BtnKind::Danger => button.custom(
            ButtonCustomVariant::new(cx)
                .color(soft(t.bad, 0.08))
                .foreground(t.bad)
                .hover(soft(t.bad, 0.14))
                .active(soft(t.bad, 0.18)),
        ),
        BtnKind::Soft => button.custom(
            ButtonCustomVariant::new(cx)
                .color(t.btn)
                .foreground(t.text)
                .hover(t.btn_hover)
                .active(t.btn_hover),
        ),
        BtnKind::Ghost => button.custom(
            ButtonCustomVariant::new(cx)
                .color(gpui_kit::transparent_black())
                .foreground(t.dim)
                .hover(t.hover)
                .active(t.hover),
        ),
    };
    button.on_click(listener).into_any_element()
}

/// 键帽 pill:复用 `gpui-component::kbd::Kbd`，保持原生键帽观感与一致圆角。
pub fn kbd(key: &str, t: &Palette) -> AnyElement {
    Kbd::label(key.to_owned())
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .border_color(t.border_subtle)
        .text_color(t.dim)
        .into_any_element()
}

/// 带勾选微反馈的复制按钮（`gpui-component::clipboard::Clipboard`）。
pub fn copy_button(
    id: impl Into<SharedString>,
    value: impl Into<SharedString>,
    tooltip: impl Into<SharedString>,
) -> AnyElement {
    Clipboard::new(id.into())
        .with_size(Size::XSmall)
        .value(value.into())
        .tooltip(tooltip.into())
        .into_any_element()
}

/// 带回调的复制按钮（可串联 Notification 提示）。
pub fn copy_button_with_callback(
    id: impl Into<SharedString>,
    value: impl Into<SharedString>,
    tooltip: impl Into<SharedString>,
    on_copied: impl Fn(SharedString, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Clipboard::new(id.into())
        .with_size(Size::XSmall)
        .value(value.into())
        .tooltip(tooltip.into())
        .on_copied(on_copied)
        .into_any_element()
}

/// 统一空状态容器（`gpui-component::empty::Empty`：柔和虚线框 + 图标徽章 + 标题/说明 + 可选动作）。
pub fn empty_state(
    icon: IconName,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    action: Option<AnyElement>,
    t: &Palette,
) -> AnyElement {
    let title: SharedString = title.into();
    let description: SharedString = description.into();
    let mut header = EmptyHeader::new()
        .media(
            EmptyMedia::new()
                .with_variant(EmptyMediaVariant::Icon)
                .bg(t.surface_subtle)
                .border_1()
                .border_color(t.border_subtle)
                .child(Icon::new(icon).with_size(Size::Small).text_color(t.accent)),
        )
        .title(EmptyTitle::new().text_color(t.text).child(title));
    if !description.is_empty() {
        header = header.description(
            EmptyDescription::new()
                .text_color(t.dim)
                .child(description),
        );
    }
    let mut empty = Empty::new()
        .border_1()
        .border_color(t.border_subtle)
        .rounded(px(RADIUS_CARD))
        .header(header);
    if let Some(act) = action {
        empty = empty.content(EmptyContent::new().child(act));
    }
    empty.into_any_element()
}

/// 统一语义提示条（`gpui-component::alert::Alert`），调用方可继续链式挂载 `.on_close(...)`。
pub fn alert_banner(
    id: impl Into<SharedString>,
    variant: AlertVariant,
    title: Option<SharedString>,
    message: impl Into<SharedString>,
) -> Alert {
    let icon = match variant {
        AlertVariant::Success => IconName::CircleCheck,
        AlertVariant::Warning => IconName::TriangleAlert,
        AlertVariant::Error => IconName::CircleX,
        AlertVariant::Default | AlertVariant::Info => IconName::Info,
    };
    let mut alert = Alert::new(id.into(), message.into())
        .with_variant(variant)
        .icon(icon)
        .with_size(Size::Small);
    if let Some(title) = title {
        alert = alert.title(title);
    }
    alert
}

/// 统一语义标签（`gpui-component::tag::Tag`）。
pub fn tag_chip(label: impl Into<SharedString>, variant: TagVariant) -> AnyElement {
    Tag::new()
        .with_variant(variant)
        .small()
        .rounded(px(RADIUS_CHIP))
        .child(label.into())
        .into_any_element()
}

/// 环形进度指示器（`gpui-component::progress::ProgressCircle`）。
pub fn progress_ring(
    id: impl Into<SharedString>,
    value_pct: f32,
    color: Hsla,
    size: Size,
) -> AnyElement {
    ProgressCircle::new(id.into())
        .value(value_pct)
        .color(color)
        .with_size(size)
        .into_any_element()
}

/// 路径面包屑（`gpui-component::breadcrumb::Breadcrumb`）。
pub fn breadcrumb_path(id: impl Into<SharedString>, segments: &[&str]) -> AnyElement {
    Breadcrumb::new()
        .id(id.into())
        .text_xs()
        .children(segments.iter().map(|seg| BreadcrumbItem::new((*seg).to_owned())))
        .into_any_element()
}

/// 路径自动转面包屑（含多段路径时取末尾 4 段渲染 `Breadcrumb`，否则常规截断标题）。
pub fn path_title_or_breadcrumb(
    id: impl Into<SharedString>,
    title: String,
    t: &Palette,
) -> AnyElement {
    let segs: Vec<&str> = title
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if segs.len() > 1 {
        let tail = &segs[segs.len().saturating_sub(4)..];
        div()
            .min_w_0()
            .overflow_hidden()
            .child(breadcrumb_path(id, tail))
            .into_any_element()
    } else {
        div()
            .min_w_0()
            .truncate()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.dim)
            .child(title)
            .into_any_element()
    }
}

/// 计数/圆点角标包装（`gpui-component::badge::Badge`）。
pub fn status_badge(count: usize, color: Hsla, child: AnyElement) -> AnyElement {
    Badge::new()
        .count(count)
        .color(color)
        .small()
        .child(child)
        .into_any_element()
}

/// 空状态/欢迎 hero:居中圆角舞台卡。
pub fn hero(t: &Palette) -> Div {
    card(t)
        .w(px(520.))
        .p(px(32.))
        .flex()
        .flex_col()
        .items_center()
        .gap_4()
}

/// 相对时间(≤4 字符紧凑英文单位档)。输入为 Unix 秒。
pub fn relative_time(updated_secs: u64) -> SharedString {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    let delta = now.saturating_sub(updated_secs);
    if delta < 60 {
        "<1M".into()
    } else if delta < 3600 {
        SharedString::from(format!("{}M", delta / 60))
    } else if delta < 86_400 {
        SharedString::from(format!("{}H", delta / 3600))
    } else if delta < 30 * 86_400 {
        SharedString::from(format!("{}D", delta / 86_400))
    } else if delta < 365 * 86_400 {
        SharedString::from(format!("{}MO", delta / (30 * 86_400)))
    } else {
        SharedString::from(format!("{}Y+", delta / (365 * 86_400)))
    }
}

fn format_local_time_with_now(
    ts_ms: u64,
    now: chrono::DateTime<chrono::Local>,
    compact: bool,
) -> Option<String> {
    if ts_ms == 0 {
        return None;
    }
    let dt = chrono::DateTime::from_timestamp_millis(i64::try_from(ts_ms).ok()?)?
        .with_timezone(&chrono::Local);
    if dt.date_naive() == now.date_naive() {
        return Some(dt.format("%H:%M").to_string());
    }
    use chrono::Datelike as _;
    let fmt = if dt.year() == now.year() {
        if compact { "%m-%d" } else { "%m-%d %H:%M" }
    } else if compact {
        "%y-%m-%d"
    } else {
        "%Y-%m-%d %H:%M"
    };
    Some(dt.format(fmt).to_string())
}

/// 本地真实墙上时间（预览卡等宽松位置：今日 `HH:MM`，同年 `MM-DD HH:MM`，跨年 `YYYY-MM-DD HH:MM`）。
pub fn local_time_label(ts_ms: u64) -> Option<SharedString> {
    format_local_time_with_now(ts_ms, chrono::Local::now(), false).map(SharedString::from)
}

/// 紧凑本地真实墙上时间（侧栏行尾：今日 `HH:MM`，同年 `MM-DD`，跨年 `YY-MM-DD`）。
pub fn local_time_compact(ts_ms: u64) -> SharedString {
    format_local_time_with_now(ts_ms, chrono::Local::now(), true)
        .map(SharedString::from)
        .unwrap_or_default()
}

/// 分段控件容器:柔和中性底槽 + 选中项白卡微抬起。
pub fn segmented_strip(items: Vec<AnyElement>, t: &Palette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(RADIUS_CONTROL))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .children(items)
}

/// 分段控件子项:active = card 面浮起 + 微影 + 中性正文色;inactive = 透明 + dim。
pub fn segmented_item(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    t: &Palette,
    listener: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    segmented_chip(id, label, active, true, None, t, listener)
}

/// 滑块模式下的分段项。`raised` 仅在测量未就绪时铺静态底,避免首帧空选。
pub fn segmented_tab(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    raised: bool,
    slots: &TabSlots,
    index: usize,
    t: &Palette,
    listener: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    segmented_chip(
        id,
        label,
        active,
        raised,
        Some(motion::tab_slot_probe(slots.clone(), index)),
        t,
        listener,
    )
}

fn segmented_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    raised: bool,
    probe: Option<AnyElement>,
    t: &Palette,
    listener: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let label = label.into();
    div()
        .id(id.into())
        .test_support()
        .role(Role::Tab)
        .aria_label(label.clone())
        .aria_selected(active)
        .relative()
        .px_2p5()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .text_xs()
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .cursor_pointer()
        .when(active && raised, |item| {
            item.bg(t.card).text_color(t.text).shadow(shadow_card(t))
        })
        .when(active && !raised, |item| item.text_color(t.text))
        .when(!active, |item| {
            item.text_color(t.dim)
                .hover(|style| style.bg(t.hover).text_color(t.text))
        })
        .on_click(listener)
        .child(label)
        .children(probe)
        .into_any_element()
}

/// 选中滑块。铺在标签之下,不接收点击。
pub fn tab_thumb(sample: TabThumbSample, t: &Palette) -> AnyElement {
    div()
        .absolute()
        .left(px(sample.x))
        .top(px(sample.y))
        .w(px(sample.width))
        .h(px(sample.height))
        .rounded(px(RADIUS_CHIP))
        .bg(t.card)
        .shadow(shadow_card(t))
        .into_any_element()
}

/// 分段条 + 弹簧滑块。测量完成前退回各按钮自己的静态抬起底。
pub fn sliding_segmented(
    motion_id: &'static str,
    slots: &TabSlots,
    active: usize,
    items: Vec<AnyElement>,
    t: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let thumb = slots
        .local(active)
        .and_then(|_| motion::sample_tab_thumb(motion_id, slots, active, window, cx));
    div()
        .relative()
        .flex()
        .flex_wrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(RADIUS_CONTROL))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .child(motion::tab_host_probe(slots.clone()))
        .children(thumb.map(|sample| tab_thumb(sample, t)))
        .children(items)
}

#[cfg(test)]
mod tests {
    use super::format_local_time_with_now;
    use chrono::TimeZone as _;

    #[test]
    fn format_local_time_distinguishes_today_same_year_and_older_year() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 12, 23, 17, 30, 0)
            .single()
            .expect("valid local now");
        let same_day = chrono::Local
            .with_ymd_and_hms(2026, 12, 23, 12, 15, 0)
            .single()
            .expect("valid same day")
            .timestamp_millis() as u64;
        let same_year = chrono::Local
            .with_ymd_and_hms(2026, 12, 22, 9, 5, 0)
            .single()
            .expect("valid same year")
            .timestamp_millis() as u64;
        let older_year = chrono::Local
            .with_ymd_and_hms(2025, 11, 3, 21, 8, 0)
            .single()
            .expect("valid older year")
            .timestamp_millis() as u64;

        assert_eq!(format_local_time_with_now(0, now, false), None);
        assert_eq!(
            format_local_time_with_now(same_day, now, false).as_deref(),
            Some("12:15")
        );
        assert_eq!(
            format_local_time_with_now(same_day, now, true).as_deref(),
            Some("12:15")
        );
        assert_eq!(
            format_local_time_with_now(same_year, now, false).as_deref(),
            Some("12-22 09:05")
        );
        assert_eq!(
            format_local_time_with_now(same_year, now, true).as_deref(),
            Some("12-22")
        );
        assert_eq!(
            format_local_time_with_now(older_year, now, false).as_deref(),
            Some("2025-11-03 21:08")
        );
        assert_eq!(
            format_local_time_with_now(older_year, now, true).as_deref(),
            Some("25-11-03")
        );
    }
}
