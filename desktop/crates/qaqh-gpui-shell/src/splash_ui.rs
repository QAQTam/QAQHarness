//! 窗口内开屏覆层（Android 12+ SplashScreen 节奏）：
//! - 纯矢量几何绘制品牌徽标 `[ ▮ ]`（色值与比例对齐 `core/assets/icon-source.png`），
//!   暗色模式自动反色括号、保留赤陶橙光标 `#d85d3b`；
//! - 等 `ConnectionState::Ready` + 首包 `Sessions` & `Workspaces` 到达后再退场（含超时兜底），
//!   退场结束后物理卸载（`SplashPhase::Done`），静止态零节点、零重绘。

use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, Window, div, hsla, px};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CONTROL, button, soft};
use qaqh_gpui_kit::motion::{effective_motion, shimmer_label};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::{BridgeRequest, ConnectionState};

use crate::daemon::DaemonStore;

/// 开屏最小停留时长（避免极快热启动闪一下看不清）。
const MIN_HOLD: Duration = Duration::from_millis(420);
/// `Ready` 后若名册或工作区迟迟未到，超时后放行避免卡死。
const DATA_FALLBACK_TIMEOUT: Duration = Duration::from_millis(2000);
/// 退场动画时长。
const EXIT_DURATION: Duration = Duration::from_millis(280);
/// 标题栏高度（保持顶栏拖拽与系统三键在加载/出错时始终可用）。
const TITLEBAR_HEIGHT: f32 = 42.0;

/// 品牌赤陶橙 `#d85d3b`。
fn brand_accent() -> Hsla {
    hsla(13.0 / 360.0, 0.67, 0.54, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashPhase {
    Holding,
    Exiting { started_at: Instant },
    Done,
}

pub struct SplashState {
    started_at: Instant,
    ready_at: Option<Instant>,
    sessions_ready: bool,
    workspaces_ready: bool,
    phase: SplashPhase,
}

impl Default for SplashState {
    fn default() -> Self {
        Self::new()
    }
}

impl SplashState {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            ready_at: None,
            sessions_ready: false,
            workspaces_ready: false,
            phase: SplashPhase::Holding,
        }
    }

    pub fn is_done(&self) -> bool {
        self.phase == SplashPhase::Done
    }

    pub fn on_connection(&mut self, state: &ConnectionState) {
        if self.phase == SplashPhase::Done {
            return;
        }
        match state {
            ConnectionState::Ready { .. } => {
                if self.ready_at.is_none() {
                    self.ready_at = Some(Instant::now());
                }
            }
            ConnectionState::Connecting | ConnectionState::Failed { .. } => {
                self.ready_at = None;
            }
        }
    }

    pub fn mark_sessions_ready(&mut self) {
        self.sessions_ready = true;
    }

    pub fn mark_workspaces_ready(&mut self) {
        self.workspaces_ready = true;
    }

    /// 推进状态机：就绪后在 `MIN_HOLD` 到达时切入 `Exiting`，退场结束后进入 `Done`。
    pub fn tick(&mut self, now: Instant, connection: &ConnectionState, animate: bool) {
        if self.phase == SplashPhase::Done {
            return;
        }
        if matches!(connection, ConnectionState::Failed { .. }) {
            self.phase = SplashPhase::Holding;
            return;
        }
        if self.phase == SplashPhase::Holding {
            let Some(ready_at) = self.ready_at else {
                return;
            };
            let data_ready = self.sessions_ready && self.workspaces_ready;
            let timed_out = now.saturating_duration_since(ready_at) >= DATA_FALLBACK_TIMEOUT;
            let held_enough =
                !animate || now.saturating_duration_since(self.started_at) >= MIN_HOLD;
            if (data_ready || timed_out) && held_enough {
                self.phase = if animate {
                    SplashPhase::Exiting { started_at: now }
                } else {
                    SplashPhase::Done
                };
            }
        } else if let SplashPhase::Exiting { started_at } = self.phase
            && (!animate || now.saturating_duration_since(started_at) >= EXIT_DURATION)
        {
            self.phase = SplashPhase::Done;
        }
    }
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// 轻微过冲的 `easeOutBack`（灵动但不张扬，类 Android 12+ `OvershootInterpolator(0.8)`）。
fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    const C1: f32 = 1.25;
    const C3: f32 = C1 + 1.0;
    let u = t - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - clamp01(t);
    1.0 - u * u * u
}

/// 渲染开屏几何徽标 `[ ▮ ]`（独立驱动左右括号与赤陶橙光标）。
fn brand_mark(
    size: f32,
    bracket_color: Hsla,
    cursor_color: Hsla,
    bracket_spread_px: f32,
    bracket_opacity: f32,
    cursor_offset_y: f32,
    cursor_opacity: f32,
) -> Div {
    let stroke = (size * 0.145).round().max(2.0);
    let arm = (size * 0.335).round();
    let cur_w = (size * 0.150).round().max(2.0);
    let cur_h = (size * 0.365).round();

    let b_col = bracket_color.opacity(bracket_color.a * clamp01(bracket_opacity));
    let c_col = cursor_color.opacity(cursor_color.a * clamp01(cursor_opacity));

    let left_bracket = div()
        .absolute()
        .left(px(-bracket_spread_px))
        .top_0()
        .w(px(arm))
        .h(px(size))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(stroke))
                .h(px(size))
                .bg(b_col),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(arm))
                .h(px(stroke))
                .bg(b_col),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .w(px(arm))
                .h(px(stroke))
                .bg(b_col),
        );

    let right_bracket = div()
        .absolute()
        .right(px(-bracket_spread_px))
        .top_0()
        .w(px(arm))
        .h(px(size))
        .child(
            div()
                .absolute()
                .right_0()
                .top_0()
                .w(px(stroke))
                .h(px(size))
                .bg(b_col),
        )
        .child(
            div()
                .absolute()
                .right_0()
                .top_0()
                .w(px(arm))
                .h(px(stroke))
                .bg(b_col),
        )
        .child(
            div()
                .absolute()
                .right_0()
                .bottom_0()
                .w(px(arm))
                .h(px(stroke))
                .bg(b_col),
        );

    let cursor_x = (size - cur_w) * 0.5;
    let cursor = div()
        .absolute()
        .left(px(cursor_x))
        .bottom(px(-cursor_offset_y))
        .w(px(cur_w))
        .h(px(cur_h))
        .bg(c_col);

    div()
        .relative()
        .w(px(size))
        .h(px(size))
        .child(left_bracket)
        .child(right_bracket)
        .child(cursor)
}

pub(crate) fn render(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Option<AnyElement> {
    if daemon.splash.is_done() {
        return None;
    }

    let now = Instant::now();
    let animate = effective_motion(cx) != MotionLevel::Off;
    daemon.splash.tick(now, &daemon.connection, animate);
    if daemon.splash.is_done() {
        return None;
    }

    let failed = match &daemon.connection {
        ConnectionState::Failed { detail } => Some(detail.clone()),
        _ => None,
    };

    // 仅在活动动画态请求下一帧（60/120/240Hz 丝滑过渡）；出错静止后停帧省电。
    if failed.is_none() && animate {
        window.request_animation_frame();
    }

    let enter_secs = now
        .saturating_duration_since(daemon.splash.started_at)
        .as_secs_f32();
    let (
        overlay_opacity,
        bracket_spread,
        bracket_opacity,
        cursor_offset_y,
        cursor_opacity,
        text_opacity,
    ) = if !animate {
        (1.0, 0.0, 1.0, 0.0, 1.0, 1.0)
    } else if let SplashPhase::Exiting { started_at } = daemon.splash.phase {
        let p = clamp01(
            now.saturating_duration_since(started_at).as_secs_f32() / EXIT_DURATION.as_secs_f32(),
        );
        let e = ease_out_cubic(p);
        (1.0 - e, e * 18.0, 1.0 - e, e * 8.0, 1.0 - e, 1.0 - p)
    } else {
        // 克制的灵动入场：括号轻收拢锁定 + 赤陶橙光标微弹跃入 + 待机呼吸闪烁。
        let bp = clamp01(enter_secs / 0.36);
        let be = ease_out_back(bp);
        let bracket_spread = (1.0 - be) * 18.0;
        let bracket_opacity = ease_out_cubic(enter_secs / 0.20);

        let cp = clamp01((enter_secs - 0.09) / 0.34);
        let ce = ease_out_back(cp);
        let cursor_offset_y = (1.0 - ce) * 16.0;
        let cursor_enter = ease_out_cubic((enter_secs - 0.09) / 0.16);
        let cursor_blink = if failed.is_some() || enter_secs < 0.48 {
            1.0
        } else {
            let phase = ((enter_secs - 0.48) * std::f32::consts::TAU / 1.10).cos();
            0.68 + 0.32 * phase
        };
        let text_opacity = ease_out_cubic((enter_secs - 0.16) / 0.24);
        (
            1.0,
            bracket_spread,
            bracket_opacity,
            cursor_offset_y,
            cursor_enter * cursor_blink,
            text_opacity,
        )
    };

    let cursor_color = if failed.is_some() {
        t.bad
    } else {
        brand_accent()
    };

    let logo = brand_mark(
        64.0,
        t.text,
        cursor_color,
        bracket_spread,
        bracket_opacity,
        cursor_offset_y,
        cursor_opacity,
    );

    let mut stack = div()
        .flex()
        .flex_col()
        .items_center()
        .gap_5()
        .child(logo)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1p5()
                .opacity(clamp01(text_opacity))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child("QAQHarness"),
                ),
        );

    if let Some(detail) = failed {
        let tx = daemon.requests.clone();
        stack = stack.child(
            div()
                .max_w(px(420.))
                .px_4()
                .py_3()
                .rounded(px(RADIUS_CONTROL))
                .bg(t.card)
                .border_1()
                .border_color(soft(t.bad, 0.35))
                .flex()
                .flex_col()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.bad)
                        .child("无法连接到核心服务"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .text_center()
                        .child(SharedString::from(detail)),
                )
                .child(button(
                    cx,
                    BtnKind::Primary,
                    "splash-retry",
                    "重试连接",
                    t,
                    cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                        daemon.connection = ConnectionState::Connecting;
                        let _ = tx.unbounded_send(BridgeRequest::Reconnect);
                        cx.notify();
                    }),
                )),
        );
    } else {
        let status = match &daemon.connection {
            ConnectionState::Ready { .. } => "正在同步会话与工作区…",
            _ => "正在唤醒核心服务…",
        };
        stack = stack.child(div().opacity(clamp01(text_opacity)).child(shimmer_label(
            "splash-status",
            status,
            t,
        )));
    }

    Some(
        div()
            .id("splash-overlay")
            .absolute()
            .top(px(TITLEBAR_HEIGHT))
            .left_0()
            .right_0()
            .bottom_0()
            .bg(t.chrome.opacity(t.chrome.a * clamp01(overlay_opacity)))
            .opacity(clamp01(overlay_opacity))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(stack)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> ConnectionState {
        ConnectionState::Ready {
            server_instance_id: "srv".into(),
            build_id: "dev".into(),
        }
    }

    #[test]
    fn splash_holds_until_ready_and_initial_data_then_exits_and_unmounts() {
        let start = Instant::now();
        let mut s = SplashState::new();
        s.started_at = start;

        // Still connecting -> stays Holding.
        s.tick(
            start + Duration::from_secs(1),
            &ConnectionState::Connecting,
            true,
        );
        assert_eq!(s.phase, SplashPhase::Holding);

        // Ready but missing sessions/workspaces -> still Holding before timeout.
        s.on_connection(&ready());
        s.ready_at = Some(start + Duration::from_millis(100));
        s.tick(start + Duration::from_millis(500), &ready(), true);
        assert_eq!(s.phase, SplashPhase::Holding);

        // Both data arrived and MIN_HOLD passed -> transitions to Exiting.
        s.mark_sessions_ready();
        s.mark_workspaces_ready();
        let exit_at = start + Duration::from_millis(520);
        s.tick(exit_at, &ready(), true);
        assert!(matches!(s.phase, SplashPhase::Exiting { .. }));

        // After EXIT_DURATION -> Done.
        s.tick(
            exit_at + EXIT_DURATION + Duration::from_millis(1),
            &ready(),
            true,
        );
        assert_eq!(s.phase, SplashPhase::Done);
    }

    #[test]
    fn splash_unmounts_after_fallback_timeout_and_skips_anim_when_disabled() {
        let start = Instant::now();
        let mut s = SplashState::new();
        s.started_at = start;
        s.on_connection(&ready());
        s.ready_at = Some(start);
        s.tick(start + DATA_FALLBACK_TIMEOUT, &ready(), false);
        assert_eq!(s.phase, SplashPhase::Done);
    }

    #[test]
    fn easing_curves_hit_endpoints() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_back(0.65) > 1.0, "expected subtle overshoot");
    }
}
