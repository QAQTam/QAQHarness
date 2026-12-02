//! 时间线覆盖层:滚动处理器宿主 + 「回到最新消息」浮标。
//!
//! 滚动帧只更新本实体(「是否远离底部」布尔),只有在布尔真正翻转时才 `cx.notify()`;
//! 整个 `SessionStore`(时间线 + 历史行)不再因滚动而复算。

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{FollowMode, MouseButton, WeakEntity, Window, div, px};

use qaqh_gpui_kit::kit::shadow_card;
use qaqh_gpui_kit::motion::{effective_motion, presence_overlay};
use qaqh_gpui_kit::settings;
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

/// 距底容差(px):小于该距离即视为仍在底部。
const AWAY_FROM_BOTTOM_PX: f32 = 24.0;

/// 纯数据判据:离底距离与尾随态决定浮标是否显现(滚动回调与渲染共用唯一真源)。
pub(crate) fn is_away_from_bottom(
    following_tail: bool,
    scrolled_to_end: Option<bool>,
    remaining_px: f32,
) -> bool {
    !following_tail
        && (scrolled_to_end == Some(false) || remaining_px > 40.0)
        && remaining_px > AWAY_FROM_BOTTOM_PX
}

/// 列表距底判据(供 `set_scroll_handler` 与 `TimelineOverlay::render` 共用,防止判据分裂)。
pub(crate) fn away_from_list(list: &gpui_kit::ListState) -> bool {
    let remaining = (f32::from(list.max_offset_for_scrollbar().y)
        + f32::from(list.scroll_px_offset_for_scrollbar().y))
    .max(0.0);
    is_away_from_bottom(list.is_following_tail(), list.is_scrolled_to_end(), remaining)
}

/// 滚动去抖纯状态:与 gpui 上下文无关,单测可直接覆盖(零界面)。
#[derive(Default)]
pub(crate) struct ScrollDebounce {
    /// 视图是否已离开底部。
    away_from_bottom: bool,
    /// 吸收的滚动帧数(诊断口径)。
    scroll_frames: u64,
    /// 「远离底部」状态跳变次数(诊断口径,单测断言用)。
    state_changes: u64,
}

impl ScrollDebounce {
    /// 吸收一次滚动帧:只有布尔态真正翻转才返回 `true`。
    pub fn absorb_away(&mut self, away_from_bottom: bool) -> bool {
        self.scroll_frames += 1;
        if self.away_from_bottom == away_from_bottom {
            return false;
        }
        self.away_from_bottom = away_from_bottom;
        self.state_changes += 1;
        true
    }

    pub fn away_from_bottom(&self) -> bool {
        self.away_from_bottom
    }

    pub fn scroll_frames(&self) -> u64 {
        self.scroll_frames
    }

    pub fn state_changes(&self) -> u64 {
        self.state_changes
    }
}

pub struct TimelineOverlay {
    store: WeakEntity<SessionStore>,
    scroll: ScrollDebounce,
}

impl TimelineOverlay {
    pub fn new(store: WeakEntity<SessionStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            scroll: ScrollDebounce::default(),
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

    /// 当前是否已经偏离底部(浮标显现判据,与滚动回调共用 `away_from_list`)。
    fn away_now(&self, store: &SessionStore) -> bool {
        away_from_list(&store.timeline_list)
    }
}

impl Render for TimelineOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(store) = self.store.upgrade() else {
            return div().into_any_element();
        };
        let t: Palette = *cx.colors();
        let away = {
            let store = store.read(cx);
            self.away_now(store)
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
                        gpui_kit::component::tooltip::Tooltip::new("回到最新消息")
                            .build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|overlay, _, _, cx| {
                        let Some(store) = overlay.store.upgrade() else {
                            return;
                        };
                        store.update(cx, |store, cx| {
                            store.timeline_list.scroll_to_end();
                            if settings::get(cx).behavior.stream_follow {
                                store.timeline_list.set_follow_mode(FollowMode::Tail);
                            }
                            cx.notify();
                        });
                        overlay.observe_scroll(false, cx);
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
#[cfg(test)]
mod tests {
    use super::{ScrollDebounce, is_away_from_bottom};

    /// 宪法 #12 反证:连续 100 次停留在底部区间的滚动帧,状态变更必须为 0。
    #[test]
    fn scroll_frames_at_bottom_never_change_overlay_state() {
        let mut debounce = ScrollDebounce::default();
        for _ in 0..100 {
            assert!(!debounce.absorb_away(false), "底部区间滚动触发了状态跳变");
        }
        assert_eq!(debounce.state_changes(), 0);
        assert_eq!(debounce.scroll_frames(), 100);
        assert!(debounce.absorb_away(true), "真正离底未上报");
        assert_eq!(debounce.state_changes(), 1);
        assert!(!debounce.absorb_away(true), "同态重复上报");
    }

    /// 宪法 #12 反证:缓速上滚先离底 <24px 再滚过阈值,浮标必须正常显现且回底后消失。
    #[test]
    fn smooth_scroll_up_past_threshold_flips_overlay_visibility() {
        let mut debounce = ScrollDebounce::default();
        // 缓速上滚第一格:已离开尾随态但距底仅 12px(< 24px),此时不应提前锁死 away=true。
        let step1 = is_away_from_bottom(false, Some(false), 12.0);
        assert!(!step1);
        assert!(!debounce.absorb_away(step1));
        assert_eq!(debounce.state_changes(), 0);

        // 继续上滚至距底 120px:必须翻转并触发浮标显现。
        let step2 = is_away_from_bottom(false, Some(false), 120.0);
        assert!(step2);
        assert!(debounce.absorb_away(step2));
        assert_eq!(debounce.state_changes(), 1);

        // 手动滚回距底 10px(未重挂 FollowMode::Tail):必须翻转并隐藏浮标。
        let step3 = is_away_from_bottom(false, Some(false), 10.0);
        assert!(!step3);
        assert!(debounce.absorb_away(step3));
        assert_eq!(debounce.state_changes(), 2);
    }
}
