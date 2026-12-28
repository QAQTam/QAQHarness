//! 时间线左侧轮次导轨与悬停预览浮卡(Turn Minimap Rail & Preview Popover):
//! - 仅在对话轮次 >= 2 且鼠标靠近时间线左缘(或悬停在导轨/预览卡上)时经 `presence_overlay` 显现;
//! - 竖向圆点轨标示每轮用户提问与当前视口所在轮次;
//! - 悬停圆点弹出 L3 预览卡(提问摘要 / 助手回复摘要 / 轮次序号与耗时),点击即跳转对齐该轮起点。

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, ListOffset, MouseButton, Render, SharedString, WeakEntity,
    Window, div, px,
};
use qaqh_protocol::{BlockActor, BlockKind, BlockView, InputPurpose};

use qaqh_gpui_kit::kit::{RADIUS_POPOVER, shadow_card, shadow_popover, soft};
use qaqh_gpui_kit::motion::{effective_motion, presence_overlay};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;
use crate::timeline::{TimelineItem, content_text};

const RAIL_PILL_W: f32 = 20.0;
const RAIL_MAX_H: f32 = 320.0;
const PREVIEW_CARD_W: f32 = 280.0;
const PREVIEW_GAP: f32 = 8.0;

struct TurnNavItem {
    display_index: usize,
    prompt: String,
    reply_preview: String,
    time_label: Option<String>,
}

fn collapse_preview_text(raw: &str, max_chars: usize) -> String {
    let joined = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let truncated: String = joined.chars().take(max_chars).collect();
    format!("{truncated}…")
}

fn collect_turns(store: &SessionStore, display_items: &[TimelineItem]) -> Vec<TurnNavItem> {
    let mut turn_starts: Vec<(usize, usize)> = Vec::new();
    for (display_idx, item) in display_items.iter().enumerate() {
        let TimelineItem::Single(entry_idx) = item else {
            continue;
        };
        if let Some(BlockView {
            kind: BlockKind::User,
            actor,
            purpose,
            ..
        }) = store.entries.get(*entry_idx)
            && *actor == Some(BlockActor::User)
            && *purpose == Some(InputPurpose::TriggerTurn)
        {
            turn_starts.push((*entry_idx, display_idx));
        }
    }

    if turn_starts.len() < 2 {
        return Vec::new();
    }

    let last_turn_idx = turn_starts.len() - 1;
    let mut result = Vec::with_capacity(turn_starts.len());

    for (idx, &(start_entry, display_index)) in turn_starts.iter().enumerate() {
        let end_entry = turn_starts
            .get(idx + 1)
            .map(|&(next_start, _)| next_start)
            .unwrap_or(store.entries.len());

        let (prompt, turn_id, prompt_at_ms) = match store.entries.get(start_entry) {
            Some(BlockView {
                kind: BlockKind::User,
                content,
                images,
                attachments,
                turn_id,
                created_at_ms,
                ..
            }) => {
                let text = collapse_preview_text(&content_text(store, content), 120);
                let prompt = if !text.is_empty() {
                    text
                } else if !images.is_empty() || !attachments.is_empty() {
                    "图片 / 附件提问".to_owned()
                } else {
                    "用户提问".to_owned()
                };
                (
                    prompt,
                    turn_id.as_ref(),
                    (*created_at_ms > 0).then_some(*created_at_ms),
                )
            }
            _ => continue,
        };

        let mut answer_preview: Option<String> = None;
        let mut reasoning_preview: Option<String> = None;
        let mut last_answer_at_ms: Option<u64> = None;
        let mut last_reasoning_at_ms: Option<u64> = None;

        for entry in store
            .entries
            .get(start_entry + 1..end_entry)
            .into_iter()
            .flatten()
        {
            let BlockView {
                kind,
                content,
                created_at_ms,
                turn_id: block_turn_id,
                ..
            } = entry;
            if let Some(tid) = turn_id
                && block_turn_id.as_ref() != Some(tid)
            {
                continue;
            }
            if !matches!(kind, BlockKind::Answer | BlockKind::Reasoning) {
                continue;
            }
            if *created_at_ms > 0 {
                match kind {
                    BlockKind::Answer => last_answer_at_ms = Some(*created_at_ms),
                    BlockKind::Reasoning => last_reasoning_at_ms = Some(*created_at_ms),
                    _ => {}
                }
            }
            let collapsed = collapse_preview_text(&content_text(store, content), 140);
            if collapsed.is_empty() {
                continue;
            }
            match kind {
                BlockKind::Answer if answer_preview.is_none() => {
                    answer_preview = Some(collapsed);
                }
                BlockKind::Reasoning if reasoning_preview.is_none() => {
                    reasoning_preview = Some(collapsed);
                }
                _ => {}
            }
        }

        if answer_preview.is_none() && idx == last_turn_idx {
            for (_, kind, text) in &store.streaming {
                let collapsed = collapse_preview_text(text, 140);
                if collapsed.is_empty() {
                    continue;
                }
                match kind {
                    BlockKind::Answer if answer_preview.is_none() => {
                        answer_preview = Some(collapsed);
                    }
                    BlockKind::Reasoning if reasoning_preview.is_none() => {
                        reasoning_preview = Some(collapsed);
                    }
                    _ => {}
                }
            }
        }

        let reply_preview = answer_preview.or(reasoning_preview).unwrap_or_else(|| {
            if idx == last_turn_idx && store.current_turn_id.is_some() {
                "回复生成中…".to_owned()
            } else {
                "无正文摘要".to_owned()
            }
        });

        let time_label = last_answer_at_ms
            .or(last_reasoning_at_ms)
            .or(prompt_at_ms)
            .and_then(qaqh_gpui_kit::kit::local_time_label)
            .map(|label| label.to_string());

        result.push(TurnNavItem {
            display_index,
            prompt,
            reply_preview,
            time_label,
        });
    }

    result
}

fn active_turn_index(store: &SessionStore, turns: &[TurnNavItem]) -> usize {
    if turns.is_empty() {
        return 0;
    }
    if store.timeline_list.is_following_tail()
        || store.timeline_list.is_scrolled_to_end() == Some(true)
    {
        return turns.len() - 1;
    }
    let top_item_ix = store.timeline_list.logical_scroll_top().item_ix;
    turns
        .iter()
        .rposition(|turn| turn.display_index <= top_item_ix)
        .unwrap_or(0)
}

/// 轮次导轨实体:鼠标靠近左缘/悬停圆点的状态全部内聚于此,
/// 变更只重绘本实体,不再写脏整个 `SessionStore` 与时间线。
pub struct TurnRail {
    store: WeakEntity<SessionStore>,
    near_left: bool,
    hovered: bool,
    card_hovered: bool,
    hovered_idx: Option<usize>,
    last_idx: Option<usize>,
}

impl TurnRail {
    pub fn new(store: WeakEntity<SessionStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            near_left: false,
            hovered: false,
            card_hovered: false,
            hovered_idx: None,
            last_idx: None,
        }
    }

    pub fn is_near_left(&self) -> bool {
        self.near_left
    }

    /// 鼠标靠近左缘:仅布尔翻转才 `cx.notify()`(滑动帧零重绘)。
    pub fn set_near_left(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.near_left == near {
            return;
        }
        self.near_left = near;
        cx.notify();
    }

    fn scroll_to_display_index(&self, display_index: usize, cx: &mut Context<Self>) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        store.update(cx, |store, cx| {
            store
                .overlay
                .update(cx, |overlay, cx| overlay.pause_for_navigation(cx));
            store.timeline_list.scroll_to(ListOffset {
                item_ix: display_index,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
    }

    fn preview_card(
        &self,
        turns: &[TurnNavItem],
        t: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hovered_idx = self.hovered_idx.filter(|&index| index < turns.len());
        let sample = presence_overlay(
            "timeline-turn-preview",
            hovered_idx.is_some(),
            120,
            window,
            cx,
        );
        if !sample.should_render() {
            return None;
        }
        let display_idx = hovered_idx
            .or(self.last_idx)
            .filter(|&index| index < turns.len())?;
        let turn = &turns[display_idx];
        let target_display_index = turn.display_index;
        let total = turns.len();
        let p = sample.progress.clamp(0.0, 1.0);
        let shift_x = if effective_motion(cx) == MotionLevel::Full {
            (1.0 - p) * -6.0
        } else {
            0.0
        };

        let footer = div()
            .pt_1()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_xs()
            .text_color(t.faint)
            .child(SharedString::from(format!(
                "{} / {}",
                display_idx + 1,
                total
            )))
            .children(turn.time_label.as_ref().map(|label| {
                div()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(t.faint)
                    .child(SharedString::from(label.clone()))
            }));

        Some(
            div()
                .id("turn-rail-preview-card")
                .occlude()
                .ml(px(shift_x))
                .opacity(p)
                .w(px(PREVIEW_CARD_W))
                .p_3()
                .rounded(px(RADIUS_POPOVER))
                .bg(t.card)
                .border_1()
                .border_color(t.border)
                .shadow(shadow_popover(t))
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap_1p5()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_hover(cx.listener(|rail, hovered: &bool, _, cx| {
                    if rail.card_hovered == *hovered {
                        return;
                    }
                    rail.card_hovered = *hovered;
                    if !*hovered && !rail.hovered {
                        rail.hovered_idx = None;
                    }
                    cx.notify();
                }))
                .on_click(cx.listener(move |rail, _, _, cx| {
                    rail.scroll_to_display_index(target_display_index, cx);
                }))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .line_clamp(2)
                        .child(SharedString::from(turn.prompt.clone())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .line_clamp(2)
                        .child(SharedString::from(turn.reply_preview.clone())),
                )
                .child(footer)
                .into_any_element(),
        )
    }
}

impl Render for TurnRail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(store) = self.store.upgrade() else {
            return div().into_any_element();
        };
        let t: Palette = *cx.colors();
        let (turns, active_idx) = {
            let store_read = store.read(cx);
            let items = store_read.timeline_items.clone();
            let turns = collect_turns(store_read, &items);
            let active = active_turn_index(store_read, &turns);
            (turns, active)
        };
        let visible = turns.len() >= 2
            && (self.near_left || self.hovered || self.card_hovered || self.hovered_idx.is_some());

        let sample = presence_overlay("timeline-turn-rail", visible, 160, window, cx);
        if !sample.should_render() || turns.len() < 2 {
            return div().into_any_element();
        }

        let p = sample.progress.clamp(0.0, 1.0);
        let shift_x = if effective_motion(cx) == MotionLevel::Full {
            (1.0 - p) * -8.0
        } else {
            0.0
        };
        let hovered_idx = self.hovered_idx;

        let dots = turns.iter().enumerate().map(|(idx, turn)| {
            let is_active = idx == active_idx;
            let is_hovered = hovered_idx == Some(idx);
            let dot_size = if is_hovered {
                8.0
            } else if is_active {
                7.0
            } else {
                5.0
            };
            let dot_color = if is_hovered || is_active {
                t.text
            } else {
                soft(t.dim, 0.45)
            };
            let target_display_index = turn.display_index;

            div()
                .id(("turn-rail-dot", idx))
                .size(px(16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |rail, hovered: &bool, _, cx| {
                    if *hovered {
                        if rail.hovered_idx != Some(idx) {
                            rail.hovered_idx = Some(idx);
                            rail.last_idx = Some(idx);
                            cx.notify();
                        }
                    } else if rail.hovered_idx == Some(idx) && !rail.hovered && !rail.card_hovered {
                        rail.hovered_idx = None;
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |rail, _, _, cx| {
                    rail.scroll_to_display_index(target_display_index, cx);
                }))
                .child(div().size(px(dot_size)).rounded_full().bg(dot_color))
        });

        let rail_pill = div()
            .id("turn-rail-dots")
            .occlude()
            .w(px(RAIL_PILL_W))
            .max_h(px(RAIL_MAX_H))
            .overflow_y_scroll()
            .py_2()
            .px_0p5()
            .rounded_full()
            .bg(soft(t.card, 0.92))
            .border_1()
            .border_color(t.border_subtle)
            .shadow(shadow_card(&t))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(dots);

        // 预览卡绝对定位，不计入导轨高度。换轮次改高度若参与居中，会把圆点从光标下挪走，进出场互相打断。
        let preview = self.preview_card(&turns, &t, window, cx);
        let hover_w = RAIL_PILL_W
            + if preview.is_some() {
                PREVIEW_GAP + PREVIEW_CARD_W
            } else {
                0.0
            };
        let cluster = div()
            .id("turn-rail-cluster")
            .relative()
            .w(px(hover_w))
            .ml(px(shift_x))
            .opacity(p)
            .on_hover(cx.listener(|rail, hovered: &bool, _, cx| {
                if rail.hovered == *hovered {
                    return;
                }
                rail.hovered = *hovered;
                if !*hovered && !rail.card_hovered {
                    rail.hovered_idx = None;
                }
                cx.notify();
            }))
            .child(rail_pill)
            .children(preview.map(|card| {
                div()
                    .absolute()
                    .left(px(RAIL_PILL_W + PREVIEW_GAP))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(card)
            }));

        div()
            .absolute()
            .left_2()
            .top_8()
            .bottom_8()
            .flex()
            .items_center()
            .child(cluster)
            .into_any_element()
    }
}
