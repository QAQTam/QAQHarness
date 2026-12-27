//! 时间线滚动控制:用户离底意图、行高稳定同步与滚轮接管。
//!
//! 不依赖 GPUI `FollowMode::Tail` 的自动再啮合:其 `layout_items` 依据
//! `items.summary().height` 判定回底,未测量行按 0 高计会在用户上滚后误判并跳底。
//! 尾随由 `ScrollState` 显式表达,滚轮由行级 `on_scroll` 接管,避开 `List::paint`
//! 冻结 `scroll_top` 与 `ScrollDelta::coalesce` 反向丢累积。

use gpui_kit::{Div, Entity, InteractiveElement, ListState, Pixels, px};

use crate::store::SessionStore;
use crate::timeline_overlay::TimelineOverlay;

/// 距底容差(px):小于该距离即视为仍在底部。
const AWAY_FROM_BOTTOM_PX: f32 = 24.0;
/// 未测量行的高度提示,稳定 `scroll_max` 与锚点像素映射。
const ROW_HEIGHT_HINT: Pixels = px(120.);
/// 鼠标滚轮每行的像素换算,与 gpui `List::paint` 一致。
const WHEEL_LINE_PX: Pixels = px(20.);

/// 纯数据判据:离底距离决定浮标是否显现(滚动回调与渲染共用唯一真源)。
pub(crate) fn is_away_from_bottom(scrolled_to_end: Option<bool>, remaining_px: f32) -> bool {
    (scrolled_to_end == Some(false) || remaining_px > 40.0) && remaining_px > AWAY_FROM_BOTTOM_PX
}

/// 列表距底判据(供滚动回调与 `TimelineOverlay::render` 共用,防止判据分裂)。
pub(crate) fn away_from_list(list: &ListState) -> bool {
    let remaining = (f32::from(list.max_offset_for_scrollbar().y)
        + f32::from(list.scroll_px_offset_for_scrollbar().y))
    .max(0.0);
    is_away_from_bottom(list.is_scrolled_to_end(), remaining)
}

/// 绑定时间线 `ListState` 滚动处理器:滚动帧回调期间 `ListState` 内部 `RefCell`
/// 仍处于 `borrow_mut`,必须经 `cx.defer` 延迟到借用释放后再读取。
pub(crate) fn bind_scroll_handler(timeline_list: &ListState, overlay: &Entity<TimelineOverlay>) {
    let scroll_list = timeline_list.clone();
    let overlay_weak = overlay.downgrade();
    timeline_list.set_scroll_handler(move |_, _, cx| {
        let scroll_list = scroll_list.clone();
        let overlay_weak = overlay_weak.clone();
        cx.defer(move |cx| {
            let away = away_from_list(&scroll_list);
            let _ = overlay_weak.update(cx, |overlay, cx| overlay.observe_scroll(away, cx));
        });
    });
}

/// 滚动去抖与用户意图态:与 gpui 上下文无关,单测可直接覆盖。
#[derive(Default)]
pub(crate) struct ScrollState {
    /// true = 用户主动离底(暂停尾随);false = 在底部(跟随最新)。
    away_from_bottom: bool,
    scroll_frames: u64,
    state_changes: u64,
}

impl ScrollState {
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

    pub fn is_following_tail(&self, stream_follow: bool) -> bool {
        stream_follow && !self.away_from_bottom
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

/// 同步行数与尾随锚点。全程保持 `FollowMode::Normal`,尾随仅由显式 `scroll_to_end` 驱动。
pub(crate) fn sync_timeline_list(list: &ListState, history_count: usize, follow_tail: bool) {
    let target_count = history_count + 1;
    let current_count = list.item_count();
    if current_count != target_count {
        let old_history = current_count.saturating_sub(1);
        let start = old_history.min(history_count);
        list.splice(start..old_history, history_count - start);
        let _ = list.clone().with_uniform_item_height(ROW_HEIGHT_HINT);
        if let Some(last) = list.item_count().checked_sub(1) {
            list.remeasure_items(last..last + 1);
        }
    }
    if follow_tail {
        list.scroll_to_end();
    }
}

/// 按像素滚动并夹紧到当前实测范围(`ListState::scroll_by` 自身不夹上界)。
pub(crate) fn scroll_wheel_pixels(list: &ListState, dy: Pixels) {
    let max = list.max_offset_for_scrollbar().y.max(px(0.));
    let current = -list.scroll_px_offset_for_scrollbar().y;
    let next = (current + dy).clamp(px(0.), max);
    if next != current {
        list.scroll_by(next - current);
    }
}

/// 在列表行上接管滚轮:每次事件基于当前 `logical_scroll_top` 直接滚动,
/// 并阻止 `List::paint` 的冻结 `scroll_top` 与 `coalesce` 反向丢累积。
pub(crate) fn bind_wheel(entity: Entity<SessionStore>, row: Div) -> Div {
    row.on_scroll(move |event, _, cx| {
        let dy = event.delta.pixel_delta(WHEEL_LINE_PX).y;
        if dy == px(0.) {
            return;
        }
        entity.update(cx, |store, cx| {
            scroll_wheel_pixels(&store.timeline_list, -dy);
            let away = away_from_list(&store.timeline_list);
            store
                .overlay
                .update(cx, |overlay, cx| overlay.observe_scroll(away, cx));
            cx.notify();
        });
        cx.stop_propagation();
    })
}

#[cfg(test)]
mod tests {
    use gpui_kit::prelude::*;
    use gpui_kit::{
        FollowMode, ListAlignment, ListState, ScrollDelta, ScrollEvent, TouchPhase, div, list,
        point, px, size,
    };

    use super::{
        ScrollState, away_from_list, bind_scroll_handler, is_away_from_bottom, scroll_wheel_pixels,
    };

    /// 宪法 #12 反证:连续 100 次停留在底部区间的滚动帧,状态变更必须为 0。
    #[test]
    fn scroll_frames_at_bottom_never_change_overlay_state() {
        let mut state = ScrollState::default();
        for _ in 0..100 {
            assert!(!state.absorb_away(false), "底部区间滚动触发了状态跳变");
        }
        assert_eq!(state.state_changes(), 0);
        assert_eq!(state.scroll_frames(), 100);
        assert!(state.absorb_away(true), "真正离底未上报");
        assert_eq!(state.state_changes(), 1);
        assert!(!state.absorb_away(true), "同态重复上报");
        assert!(!state.is_following_tail(true), "离底后不应继续尾随");
        assert!(state.absorb_away(false), "回底未上报");
        assert!(state.is_following_tail(true));
    }

    /// 宪法 #12 反证:缓速上滚先离底 <24px 再滚过阈值,浮标必须正常显现且回底后消失。
    #[test]
    fn smooth_scroll_up_past_threshold_flips_overlay_visibility() {
        let mut state = ScrollState::default();
        let step1 = is_away_from_bottom(Some(false), 12.0);
        assert!(!step1);
        assert!(!state.absorb_away(step1));
        assert_eq!(state.state_changes(), 0);

        let step2 = is_away_from_bottom(Some(false), 120.0);
        assert!(step2);
        assert!(state.absorb_away(step2));
        assert_eq!(state.state_changes(), 1);

        let step3 = is_away_from_bottom(Some(false), 10.0);
        assert!(!step3);
        assert!(state.absorb_away(step3));
        assert_eq!(state.state_changes(), 2);
    }
    /// 宪法 #12 反证:真实 GPUI `List` 派发 `ScrollEvent` 时，`List::paint` 在
    /// `list_state.0.borrow_mut()` 持有期同步触发 `scroll_handler`；`bind_scroll_handler`
    /// 经 `cx.defer` 延迟读取 `away_from_list`，零 panic 且正确推进 `TimelineOverlay::scroll_frames`。
    #[gpui_kit::test]
    fn real_list_scroll_event_never_reenters_list_state_borrow(cx: &mut gpui_kit::TestAppContext) {
        use crate::timeline_overlay::TimelineOverlay;

        struct ScrollFixture {
            list: ListState,
        }

        impl gpui_kit::Render for ScrollFixture {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                div().size_full().child(
                    list(self.list.clone(), |ix, _, _| {
                        div()
                            .h(px(40.))
                            .w_full()
                            .child(format!("row-{ix}"))
                            .into_any_element()
                    })
                    .size_full(),
                )
            }
        }

        let cx = cx.add_empty_window();
        let list_state = ListState::new(20, ListAlignment::Top, px(200.));
        let overlay = cx.new(|overlay_cx| {
            TimelineOverlay::new(gpui_kit::WeakEntity::new_invalid(), overlay_cx)
        });
        bind_scroll_handler(&list_state, &overlay);

        cx.draw(point(px(0.), px(0.)), size(px(400.), px(200.)), |_, cx| {
            cx.new(|_| ScrollFixture {
                list: list_state.clone(),
            })
            .into_any_element()
        });
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });

        assert_eq!(cx.update(|_, cx| overlay.read(cx).scroll_frames()), 1);
    }

    /// 红→绿反证: `FollowMode::Tail` 会在内容高度收缩时自动再啮合导致跳底,
    /// 而 `FollowMode::Normal` + 显式 `scroll_to_end` 保持用户上滚后的位置。
    #[gpui_kit::test]
    fn normal_follow_prevents_auto_snap_back_after_scroll_up(cx: &mut gpui_kit::TestAppContext) {
        struct ScrollFixture {
            list: ListState,
        }

        impl gpui_kit::Render for ScrollFixture {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                div().size_full().child(
                    list(self.list.clone(), |ix, _, _| {
                        div()
                            .h(px(40.))
                            .w_full()
                            .child(format!("row-{ix}"))
                            .into_any_element()
                    })
                    .size_full(),
                )
            }
        }

        let mut cx = cx.add_empty_window();
        let list_state = ListState::new(20, ListAlignment::Top, px(200.)).measure_all();
        let draw = |cx: &mut gpui_kit::VisualTestContext, list: &ListState| {
            let list = list.clone();
            cx.draw(
                point(px(0.), px(0.)),
                size(px(400.), px(200.)),
                move |_, cx| cx.new(|_| ScrollFixture { list }).into_any_element(),
            );
        };

        draw(&mut cx, &list_state);
        list_state.set_follow_mode(FollowMode::Tail);
        draw(&mut cx, &list_state);
        assert!(list_state.is_following_tail());

        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        assert!(!list_state.is_following_tail(), "上滚应暂停尾随");
        assert!(away_from_list(&list_state));

        list_state.splice(15..20, 0);
        draw(&mut cx, &list_state);
        assert!(
            list_state.is_following_tail(),
            "Tail 模式应在高度收缩时自动再啮合(跳底)"
        );

        list_state.reset(20);
        list_state.set_follow_mode(FollowMode::Normal);
        draw(&mut cx, &list_state);
        list_state.scroll_to_end();
        draw(&mut cx, &list_state);
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        assert!(away_from_list(&list_state), "上滚后应判定离底");
        list_state.splice(15..20, 0);
        draw(&mut cx, &list_state);
        assert!(!list_state.is_following_tail(), "Normal 模式不应自动再啮合");

        // 后续内容追加也不应把用户拖回底部。
        list_state.splice(15..15, 5);
        draw(&mut cx, &list_state);
        assert!(!list_state.is_following_tail());
        assert!(away_from_list(&list_state), "追加内容不应拉回底部");
    }

    /// 滚轮接管以实时锚点为准并夹在实测范围内:连续反向与超大增量都不越界。
    #[gpui_kit::test]
    fn wheel_scroll_uses_live_anchor_and_clamps(cx: &mut gpui_kit::TestAppContext) {
        struct ScrollFixture {
            list: ListState,
        }

        impl gpui_kit::Render for ScrollFixture {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                div().size_full().child(
                    list(self.list.clone(), |ix, _, _| {
                        div()
                            .h(px(40.))
                            .w_full()
                            .child(format!("row-{ix}"))
                            .into_any_element()
                    })
                    .size_full(),
                )
            }
        }

        let mut cx = cx.add_empty_window();
        let list_state = ListState::new(20, ListAlignment::Top, px(200.)).measure_all();
        let draw = |cx: &mut gpui_kit::VisualTestContext, list: &ListState| {
            let list = list.clone();
            cx.draw(
                point(px(0.), px(0.)),
                size(px(400.), px(200.)),
                move |_, cx| cx.new(|_| ScrollFixture { list }).into_any_element(),
            );
        };
        draw(&mut cx, &list_state);
        list_state.scroll_to_end();
        draw(&mut cx, &list_state);
        let max = list_state.max_offset_for_scrollbar().y;
        assert_eq!(-list_state.scroll_px_offset_for_scrollbar().y, max);

        scroll_wheel_pixels(&list_state, px(-120.));
        assert_eq!(
            -list_state.scroll_px_offset_for_scrollbar().y,
            max - px(120.)
        );
        scroll_wheel_pixels(&list_state, px(50.));
        assert_eq!(
            -list_state.scroll_px_offset_for_scrollbar().y,
            max - px(70.)
        );
        scroll_wheel_pixels(&list_state, px(99999.));
        assert_eq!(-list_state.scroll_px_offset_for_scrollbar().y, max);
        scroll_wheel_pixels(&list_state, px(-99999.));
        assert_eq!(-list_state.scroll_px_offset_for_scrollbar().y, px(0.));
    }
}
