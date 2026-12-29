//! 时间线覆盖层:滚动意图态宿主 + 「回到最新消息」浮标。
//!
//! 滚动帧只更新本实体(「是否远离底部」布尔),只有在布尔真正翻转时才 `cx.notify()`;
//! 整个 `SessionStore`(时间线 + 历史行)不再因滚动而复算。

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{MouseButton, Role, TestSupportExt as _, WeakEntity, Window, div, px};

use qaqh_gpui_kit::kit::shadow_card;
use qaqh_gpui_kit::motion::{effective_motion, presence_overlay};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;
use crate::timeline_scroll::{ScrollState, away_from_list};

pub struct TimelineOverlay {
    store: WeakEntity<SessionStore>,
    scroll: ScrollState,
}

impl TimelineOverlay {
    pub fn new(store: WeakEntity<SessionStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            scroll: ScrollState::default(),
        }
    }

    /// 吸收一次滚动帧:只有布尔态真正翻转才 `cx.notify()`。
    pub fn observe_scroll(&mut self, away_from_bottom: bool, cx: &mut Context<Self>) {
        if self.scroll.absorb_away(away_from_bottom) {
            cx.notify();
        }
    }

    pub fn away_from_bottom(&self) -> bool {
        self.scroll.away_from_bottom()
    }

    pub fn scroll_frames(&self) -> u64 {
        self.scroll.scroll_frames()
    }

    pub fn state_changes(&self) -> u64 {
        self.scroll.state_changes()
    }

    pub fn is_following_tail(&self, stream_follow: bool) -> bool {
        self.scroll.is_following_tail(stream_follow)
    }

    /// 跳转历史位置(turn rail / 搜索命中):暂停尾随,避免被后续帧拉回底部。
    pub fn pause_for_navigation(&mut self, cx: &mut Context<Self>) {
        self.observe_scroll(true, cx);
    }

    /// 用户主动回到底部:恢复尾随。
    pub fn resume_tail(&mut self, cx: &mut Context<Self>) {
        self.observe_scroll(false, cx);
    }
}

impl Render for TimelineOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(store) = self.store.upgrade() else {
            return div().into_any_element();
        };
        let t: Palette = *cx.colors();
        let stream_follow = qaqh_gpui_kit::settings::get(cx).behavior.stream_follow;
        let away = {
            let store = store.read(cx);
            // 同步用户意图态:滚动条拖动等路径不派发 scroll_handler,仍以几何为准。
            let away = !self.scroll.is_following_tail(stream_follow)
                && away_from_list(&store.timeline_list);
            self.scroll.absorb_away(away);
            away
        };
        let sample = presence_overlay("timeline-scroll-latest", away, 160, window, cx);
        if !sample.should_render() {
            return div().into_any_element();
        }
        let p = sample.progress.clamp(0.0, 1.0);
        let shift = if effective_motion(cx) == MotionLevel::Full {
            (1.0 - p) * 8.0
        } else {
            0.0
        };
        div()
            .absolute()
            .bottom_3()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("scroll-to-latest-msg")
                    .role(Role::Button)
                    .test_support()
                    .aria_label("回到最新消息")
                    .size(px(32.))
                    .mt(px(shift))
                    .opacity(p)
                    .rounded_full()
                    .bg(t.card)
                    .border_1()
                    .border_color(t.border)
                    .shadow(shadow_card(&t))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(t.card_hover))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new("回到最新消息").build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|overlay, _, _, cx| {
                        let Some(store) = overlay.store.upgrade() else {
                            return;
                        };
                        overlay.resume_tail(cx);
                        store.update(cx, |store, cx| {
                            store.timeline_list.scroll_to_end();
                            cx.notify();
                        });
                    }))
                    .child(
                        Icon::new(IconName::ArrowDown)
                            .with_size(Size::XSmall)
                            .text_color(t.text),
                    ),
            )
            .into_any_element()
    }
}
