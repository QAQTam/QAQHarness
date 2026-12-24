//! 时间线渲染(DESIGN LAW v3.0 · v5.0.0):
//! - 纯净悬浮主舞台:去掉冗余会话头,专注叙事阅读与交互;
//! - Antigravity 无框轨迹脊柱(ToolBurst / Thinking):左侧 1px 脊柱 + 物理弹簧 MotionReveal;
//! - 中性扫光思考态 + 底部 20px 渐隐过渡 + 无空白常驻 footer。

use std::collections::HashSet;
use std::time::Instant;

use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ClickEvent, Context, Div, DragMoveEvent, Entity,
    FollowMode, FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
    div, list, px, relative,
};
use gpui_kit::base::{SelectableText, TextSelection};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::assets::IconName;
use qaqh_protocol::{
    ActivityState, BlockId, ContentRef, PermissionGrantScope, ToolCallId, TurnId, TurnTerminal,
};
use qaqh_protocol::{
    BlockActor, BlockKind, BlockView, ChoiceTone, CommandInteractionResolution,
    ExecSessionStateView, ImageRefView, InputPurpose, PermissionDecisionKind, InteractionKind,
    ToolCallStatus, ToolCallView, ToolArtifactView,
};

use qaqh_gpui_kit::icons::{AppIcon, command_icon, render_app_icon};
use qaqh_gpui_kit::kit::{
    RADIUS_BUBBLE, RADIUS_CARD, RADIUS_CHIP, RADIUS_CONTROL, shadow_card, soft,
};
use qaqh_gpui_kit::motion::{
    accordion_reveal, bottom_fade_mask, effective_motion, live_dot,
    shimmer_label, spring_chevron, top_fade_mask,
};
use qaqh_gpui_kit::primitives::action_button;
use qaqh_gpui_kit::settings::{self, MESSAGE_MAX_WIDTH_PX, MotionLevel};
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::activity_phrase::{
    extract_streaming_description, live_answer_phrase, live_work_phrase, summarize_burst,
    summarize_work_trace, tool_description,
};
use crate::store::{ArgStream, SessionStore};

/// 大内容未到货时的占位(blob 帧到达后重渲染)。
pub(crate) const CONTENT_LOADING: &str = "内容加载中…";

/// 内容引用 → 可渲染文本(blob 走 store 的字节缓存)。
pub(crate) fn content_text(store: &SessionStore, content: &ContentRef) -> String {
    store.content_text(content)
}

/// 视图投影条目:单条、连续成功工具归组(展开模式)、或限高过程轨迹视窗(折叠模式)。
pub(crate) enum TimelineItem {
    Single(usize),
    ToolBurst {
        group_id: usize,
        indices: Vec<usize>,
    },
    WorkTrace {
        trace_key: String,
        turn_id: Option<TurnId>,
        indices: Vec<usize>,
        attach_live_tail: bool,
    },
    TurnOutcome(TurnId),
    Surface(String),
    Optimistic(String),
}

pub(crate) struct TimelineProjection {
    pub(crate) items: Vec<TimelineItem>,
    pub(crate) live_tail_attached: bool,
    pub(crate) live_tail_key: String,
    pub(crate) live_tail_turn_id: Option<TurnId>,
}

fn find_tool<'a>(store: &'a SessionStore, call_id: &ToolCallId) -> Option<&'a ToolCallView> {
    store.tools.iter().find(|tool| &tool.tool_call_id == call_id)
}

/// 工具参数 → JSON 对象(V3 参数是 `ContentRef`;大参数走 blob 时要等字节到货)。
fn tool_args(store: &SessionStore, tool: &ToolCallView) -> Option<serde_json::Value> {
    serde_json::from_str(&store.content_text(tool.args.as_ref()?)).ok()
}

fn is_trace_foldable_tool_view(store: &SessionStore, tool: &ToolCallView) -> bool {
    if crate::handoff_facts::handoff_facts(tool, |content| store.content_text(content)).is_some() {
        return false;
    }
    tool.status != ToolCallStatus::AwaitingInteraction
}

fn is_groupable_tool(store: &SessionStore, block: &BlockView) -> bool {
    if block.kind != BlockKind::ToolCall {
        return false;
    }
    let Some(call_id) = block.tool_call_id.as_ref() else {
        return false;
    };
    let Some(tool) = find_tool(store, call_id) else {
        return false;
    };
    if crate::handoff_facts::handoff_facts(tool, |content| store.content_text(content)).is_some() {
        return false;
    }
    tool.status == ToolCallStatus::Succeeded
}

fn has_live_answer_stream(store: &SessionStore) -> bool {
    store.streaming.iter().any(|(_, kind, text)| {
        *kind == BlockKind::Answer && has_assistant_text(*kind, text)
    })
}

fn qwen4_reasoning_unfolded(store: &SessionStore, block_model: Option<&str>) -> bool {
    let active = store.uncollapsed_reasoning_active();
    match block_model {
        Some(model) if qaqh_gpui_wire::profile_vocab::is_qwen4_max_model_id(model) => {
            store.provider_has_qwen4_max_optimization(model) || active
        }
        Some(_) => false,
        None => active,
    }
}

fn is_live_unreferenced_tool(
    referenced: &HashSet<&ToolCallId>,
    tool: &ToolCallView,
) -> bool {
    !referenced.contains(&tool.tool_call_id) && !is_terminal_status(tool.status)
}

fn has_live_foldable_tail(store: &SessionStore) -> bool {
    let unfold_live = store.uncollapsed_reasoning_active();
    let has_live_reasoning = store.streaming.iter().any(|(_, kind, text)| {
        *kind != BlockKind::Answer
            && !(*kind == BlockKind::Reasoning && unfold_live)
            && has_assistant_text(*kind, text)
    });
    if has_live_reasoning || !store.arg_stream.is_empty() {
        return true;
    }
    let referenced: HashSet<&ToolCallId> = store
        .entries
        .iter()
        .filter_map(|block| block.tool_call_id.as_ref())
        .collect();
    store
        .tools
        .iter()
        .any(|tool| {
            is_live_unreferenced_tool(&referenced, tool) && is_trace_foldable_tool_view(store, tool)
        })
}

fn entry_turn_id(block: &BlockView) -> Option<TurnId> {
    block.turn_id.clone()
}

fn is_user_turn_trigger(block: &BlockView) -> bool {
    block.kind == BlockKind::User
        && block.actor == Some(BlockActor::User)
        && block.purpose == Some(InputPurpose::TriggerTurn)
}

fn visible_terminal_for_turn<'a>(
    turns: &'a [qaqh_protocol::TurnSummary],
    turn_id: &TurnId,
) -> Option<&'a TurnTerminal> {
    turns
        .iter()
        .find(|turn| &turn.turn_id == turn_id)
        .and_then(|turn| turn.terminal.as_ref())
        .filter(|terminal| !matches!(terminal, TurnTerminal::Completed))
}

fn append_orphan_turn_outcomes(
    items: &mut Vec<TimelineItem>,
    turns: &[qaqh_protocol::TurnSummary],
    emitted: &HashSet<TurnId>,
) {
    for turn in turns {
        if !emitted.contains(&turn.turn_id)
            && visible_terminal_for_turn(turns, &turn.turn_id).is_some()
        {
            items.push(TimelineItem::TurnOutcome(turn.turn_id.clone()));
        }
    }
}

pub(crate) fn build_timeline_items(
    store: &SessionStore,
    collapse_work_trace: bool,
) -> TimelineProjection {
    let mut emitted_turns: HashSet<TurnId> = HashSet::new();
    let has_live_answer = has_live_answer_stream(store);
    if !collapse_work_trace {
        let mut items = Vec::new();
        let mut burst: Vec<usize> = Vec::new();
        let mut current_turn: Option<TurnId> = None;
        let flush = |burst: &mut Vec<usize>, items: &mut Vec<TimelineItem>| {
            if burst.len() >= 2 {
                let group_id = burst[0];
                items.push(TimelineItem::ToolBurst {
                    group_id,
                    indices: std::mem::take(burst),
                });
            } else if let Some(single) = burst.pop() {
                items.push(TimelineItem::Single(single));
            }
        };
        let flush_turn = |current_turn: &mut Option<TurnId>,
                          items: &mut Vec<TimelineItem>,
                          emitted_turns: &mut HashSet<TurnId>| {
            if let Some(tid) = current_turn.take()
                && visible_terminal_for_turn(&store.turns, &tid).is_some()
                && emitted_turns.insert(tid.clone())
            {
                items.push(TimelineItem::TurnOutcome(tid));
            }
        };

        for (index, entry) in store.entries.iter().enumerate() {
            if hidden_timeline_entry(store, entry) {
                continue;
            }
            if let Some(tid) = entry.turn_id.as_ref()
                && current_turn.as_ref() != Some(tid)
            {
                flush(&mut burst, &mut items);
                flush_turn(&mut current_turn, &mut items, &mut emitted_turns);
                current_turn = Some(tid.clone());
            }
            if is_groupable_tool(store, entry) {
                burst.push(index);
            } else {
                flush(&mut burst, &mut items);
                items.push(TimelineItem::Single(index));
            }
        }
        flush(&mut burst, &mut items);
        flush_turn(&mut current_turn, &mut items, &mut emitted_turns);
        append_orphan_turn_outcomes(&mut items, &store.turns, &emitted_turns);
        crate::a2ui::host::inject_surface_items(store, &mut items);
        crate::optimistic::push_item(store, &mut items);
        return TimelineProjection {
            items,
            live_tail_attached: false,
            live_tail_key: format!("trace-{}", store.entries.len()),
            live_tail_turn_id: store.current_turn_id.clone(),
        };
    }

    // 按用户轮次分段:助手每次发言(Answer)一律按原始时间序直接展现,绝不撤回或误折最终回复;
    // 发言之间连续的思考与工具调用按顺序归入 WorkTrace 折叠块。
    let mut turn_bounds: Vec<usize> = store
        .entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| is_user_turn_trigger(entry).then_some(idx))
        .collect();
    if turn_bounds.first().copied() != Some(0) && !store.entries.is_empty() {
        turn_bounds.insert(0, 0);
    }

    let mut items = Vec::new();
    let mut last_non_foldable_anchor: usize = 0;

    for (turn_idx, &turn_start) in turn_bounds.iter().enumerate() {
        let turn_end = turn_bounds
            .get(turn_idx + 1)
            .copied()
            .unwrap_or(store.entries.len());
        let turn_id = store.entries[turn_start..turn_end]
            .iter()
            .find_map(entry_turn_id);

        let mut trace_indices: Vec<usize> = Vec::new();
        let mut trace_anchor = last_non_foldable_anchor;
        let flush_trace = |trace_indices: &mut Vec<usize>,
                           items: &mut Vec<TimelineItem>,
                           anchor: usize,
                           turn_id: &Option<TurnId>| {
            if trace_indices.is_empty() {
                return;
            }
            items.push(TimelineItem::WorkTrace {
                trace_key: format!("trace-{anchor}"),
                turn_id: turn_id.clone(),
                indices: std::mem::take(trace_indices),
                attach_live_tail: false,
            });
        };

        for index in turn_start..turn_end {
            let Some(entry) = store.entries.get(index) else {
                continue;
            };
            if hidden_timeline_entry(store, entry) {
                continue;
            }
            let foldable = match entry.kind {
                BlockKind::ToolCall => entry
                    .tool_call_id
                    .as_ref()
                    .and_then(|call_id| find_tool(store, call_id))
                    .is_some_and(|tool| is_trace_foldable_tool_view(store, tool)),
                BlockKind::Reasoning => !qwen4_reasoning_unfolded(store, entry.model.as_deref()),
                BlockKind::Answer | BlockKind::User | BlockKind::ToolResult | BlockKind::System => {
                    false
                }
            };

            if foldable {
                if trace_indices.is_empty() {
                    trace_anchor = last_non_foldable_anchor;
                }
                trace_indices.push(index);
            } else {
                flush_trace(&mut trace_indices, &mut items, trace_anchor, &turn_id);
                items.push(TimelineItem::Single(index));
                last_non_foldable_anchor = index + 1;
            }
        }
        flush_trace(&mut trace_indices, &mut items, trace_anchor, &turn_id);
        if let Some(tid) = turn_id.as_ref()
            && visible_terminal_for_turn(&store.turns, tid).is_some()
            && emitted_turns.insert(tid.clone())
        {
            items.push(TimelineItem::TurnOutcome(tid.clone()));
        }
    }
    append_orphan_turn_outcomes(&mut items, &store.turns, &emitted_turns);

    let live_foldable = has_live_foldable_tail(store);
    let can_attach = (live_foldable || (store.is_running() && !has_live_answer))
        && matches!(items.last(), Some(TimelineItem::WorkTrace { .. }));
    let mut live_tail_attached = false;
    if can_attach && let Some(TimelineItem::WorkTrace { attach_live_tail, .. }) = items.last_mut() {
        *attach_live_tail = true;
        live_tail_attached = true;
    }
    crate::a2ui::host::inject_surface_items(store, &mut items);
    crate::optimistic::push_item(store, &mut items);

    TimelineProjection {
        items,
        live_tail_attached,
        live_tail_key: format!("trace-{last_non_foldable_anchor}"),
        live_tail_turn_id: store.current_turn_id.clone(),
    }
}

/// 搜索跳转索引映射:原始 entry 下标 → (投影列表项下标, 若位于折叠 WorkTrace 内则返回 trace_key)。
pub(crate) fn display_index_for_entry(
    store: &SessionStore,
    collapse_work_trace: bool,
    entry_index: usize,
) -> (usize, Option<String>) {
    let projection = build_timeline_items(store, collapse_work_trace);
    for (idx, item) in projection.items.iter().enumerate() {
        match item {
            TimelineItem::Single(index) if *index == entry_index => return (idx, None),
            TimelineItem::ToolBurst { indices, .. } if indices.contains(&entry_index) => {
                return (idx, None);
            }
            TimelineItem::WorkTrace {
                trace_key, indices, ..
            } if indices.contains(&entry_index) => {
                return (idx, Some(trace_key.clone()));
            }
            _ => {}
        }
    }
    (0, None)
}

/// 「复制回复」:跟随最后一条 assistant 输出,把该条回复的原始 Markdown 写入剪贴板（icon-first）。
fn copy_last_reply_button(
    entity: &Entity<SessionStore>,
    entry_idx: usize,
    t: &Palette,
) -> AnyElement {
    let entity = entity.downgrade();
    div()
        .id("copy-last-reply")
        .mt_1p5()
        .self_start()
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .text_color(t.dim)
        .hover(|style| style.bg(t.hover).text_color(t.text))
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("复制此条回复").build(window, cx)
        })
        .child(Icon::new(IconName::Copy).with_size(Size::XSmall))
        .on_click(move |_, _, cx| {
            let _ = entity.update(cx, |store, cx| {
                if let Some(block) = store.entries.get(entry_idx) {
                    let text = content_text(store, &block.content);
                    if !text.is_empty() {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                    }
                }
            });
        })
        .into_any_element()
}

fn state_label(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Pending => "已就绪",
        ToolCallStatus::AwaitingInteraction => "等待确认",
        ToolCallStatus::Running => "执行中",
        ToolCallStatus::Cancelling => "取消中",
        ToolCallStatus::Succeeded => "已完成",
        ToolCallStatus::Failed => "失败",
        ToolCallStatus::Cancelled => "已取消",
        ToolCallStatus::Indeterminate => "结果未知",
    }
}

fn state_color(status: ToolCallStatus, t: &Palette) -> Hsla {
    match status {
        ToolCallStatus::Pending => t.dim,
        ToolCallStatus::AwaitingInteraction | ToolCallStatus::Cancelling => t.warn,
        ToolCallStatus::Running => t.accent,
        ToolCallStatus::Succeeded => t.ok,
        ToolCallStatus::Failed => t.bad,
        ToolCallStatus::Cancelled | ToolCallStatus::Indeterminate => t.dim,
    }
}

fn exec_state_label(state: &ExecSessionStateView, t: &Palette) -> (&'static str, Hsla) {
    match state {
        ExecSessionStateView::Running => ("运行中", t.accent),
        ExecSessionStateView::Stopping { .. } => ("停止中", t.warn),
        ExecSessionStateView::Finished { .. } => ("已结束", t.dim),
    }
}

/// 会话活动状态的语义色:运行 accent,等待/取消 warn,空闲 dim。
pub fn status_color(status: ActivityState, t: &Palette) -> Hsla {
    match status {
        ActivityState::Running => t.accent,
        ActivityState::WaitingUser | ActivityState::Cancelling => t.warn,
        ActivityState::Idle => t.dim,
    }
}

/// 侧栏状态点:运行/待响应/取消中高亮,空闲置灰。
pub fn status_dot(status: ActivityState, t: &Palette) -> Div {
    let color = status_color(status, t);
    let label = match status {
        ActivityState::Running => "运行中",
        ActivityState::WaitingUser => "待响应",
        ActivityState::Cancelling => "取消中",
        ActivityState::Idle => "空闲",
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(div().size_1p5().rounded_full().bg(color))
        .child(div().text_xs().text_color(color).child(label))
}

fn copy_context_menu(
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut gpui_kit::App,
    message_text: &str,
    entity: &gpui_kit::WeakEntity<SessionStore>,
) -> PopupMenu {
    let selected = TextSelection::selected_text(window, cx);
    let selected_trimmed = selected.trim().to_string();
    let has_selection = !selected_trimmed.is_empty();
    let msg_owned = message_text.to_owned();
    let weak = entity.clone();
    menu.item(
        PopupMenuItem::new("复制选中内容")
            .icon(IconName::Copy)
            .disabled(!has_selection)
            .on_click(move |_, _, cx| {
                if !selected_trimmed.is_empty() {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                        selected_trimmed.clone(),
                    ));
                }
            }),
    )
    .item(
        PopupMenuItem::new("复制此条消息")
            .icon(IconName::Copy)
            .disabled(msg_owned.is_empty())
            .on_click(move |_, _, cx| {
                if !msg_owned.is_empty() {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(msg_owned.clone()));
                }
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new("复制全文对话")
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |store, cx| {
                    let text = crate::controls::conversation_text(store);
                    if !text.is_empty() {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                    }
                });
            }),
    )
}

fn user_bubble(
    id: SharedString,
    text: &str,
    entity: &Entity<SessionStore>,
    t: &Palette,
) -> AnyElement {
    let msg_text = text.to_owned();
    let weak = entity.downgrade();
    div()
        .id(id.clone())
        .self_end()
        .max_w(px(640.))
        .px_4()
        .py_2p5()
        .rounded(px(RADIUS_BUBBLE))
        .bg(t.bubble)
        .border_1()
        .border_color(soft(t.accent, 0.18))
        .text_sm()
        .text_color(t.text)
        .child(
            SelectableText::new(
                SharedString::from(format!("{id}-sel")),
                text.to_owned(),
            )
            .selection_color(t.selection_wash),
        )
        .context_menu(move |menu, window, cx| {
            copy_context_menu(menu, window, cx, &msg_text, &weak)
        })
        .into_any_element()
}

/// UTF-8 安全尾部截断。
fn utf8_tail(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let start = text.ceil_char_boundary(text.len() - max_bytes);
    (text.split_at(start).1, true)
}

fn tool_summary(store: &SessionStore, name: &str, status: ToolCallStatus) -> Option<String> {
    let entry = store.tool_catalog.as_ref()?.entry(name)?;
    match status {
        ToolCallStatus::Succeeded => Some(entry.label_done.clone()),
        ToolCallStatus::Pending | ToolCallStatus::Running => Some(entry.label_active.clone()),
        ToolCallStatus::AwaitingInteraction => Some(entry.label_active.clone()),
        _ => None,
    }
}

fn tool_category_icon(name: &str, is_exec: bool) -> IconName {
    if is_exec {
        return IconName::Terminal;
    }
    match name {
        "run_code" => IconName::FileCode,
        "read" | "read_image" => IconName::FileText,
        "edit" | "apply_patch" | "write" | "delete" => IconName::FilePen,
        "glob" | "grep" | "search" | "web_fetch" | "tool_search" => IconName::Search,
        "todo" | "todo_create" | "todo_write" | "todo_update" | "todo_list" | "task_create"
        | "task_claim" | "task_update" | "task_close" | "task_list" => IconName::ListChecks,
        "spawn_teammate" | "send_message" | "wait_teammate" | "list_teammates"
        | "interrupt_teammate" => IconName::Bot,
        "mcp_list" | "mcp_call" | "tool_call" => IconName::Blocks,
        _ => IconName::Wrench,
    }
}

fn tool_status_only(name: &str) -> bool {
    matches!(
        name,
        "ask"
            | "todo"
            | "todo_create"
            | "todo_write"
            | "todo_update"
            | "todo_list"
            | "task_list"
            | "board_list"
            | "list_teammates"
            | "get_goal"
            | "set_title"
    )
}

fn tool_status_line(name: &str, title: String, status: ToolCallStatus, t: &Palette) -> Div {
    let icon = tool_category_icon(name, false);
    let color = state_color(status, t);
    div()
        .px_2p5()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(t.dim)
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .child(div().min_w_0().truncate().child(SharedString::from(title)))
}

/// 折叠行状态 icon:loader(运行时旋转)/圈对/圈叹号。
fn tool_status_icon(call_id: &ToolCallId, status: ToolCallStatus, t: &Palette) -> AnyElement {
    let (name, spin) = match status {
        ToolCallStatus::Succeeded => (IconName::CircleCheck, false),
        ToolCallStatus::Failed | ToolCallStatus::Cancelled => (IconName::CircleAlert, false),
        ToolCallStatus::Pending => (IconName::LoaderCircle, false),
        _ => (IconName::LoaderCircle, true),
    };
    let icon = Icon::new(name)
        .with_size(Size::XSmall)
        .text_color(state_color(status, t));
    if spin {
        icon.with_animation(
            SharedString::from(format!("tool-spin-{}", call_id.as_str())),
            Animation::new(std::time::Duration::from_millis(900)).repeat(),
            |icon, value| icon.rotate(gpui_kit::Radians(value * std::f32::consts::TAU)),
        )
        .into_any_element()
    } else {
        icon.into_any_element()
    }
}

fn tool_exec_icon(
    name: &str,
    is_exec: bool,
    command: Option<&str>,
    shell: Option<&str>,
) -> AppIcon {
    if is_exec {
        command_icon(command, shell).unwrap_or(AppIcon::Lucide(IconName::Terminal))
    } else {
        AppIcon::Lucide(tool_category_icon(name, false))
    }
}

#[allow(clippy::too_many_arguments)]
fn tool_toggle(
    entity: &Entity<SessionStore>,
    call_id: &ToolCallId,
    expanded: bool,
    status: AnyElement,
    category: AppIcon,
    title: String,
    delta: Option<(usize, usize)>,
    animate_motion: bool,
    t: &Palette,
) -> gpui_kit::Stateful<Div> {
    let entity = entity.downgrade();
    let call_id = call_id.clone();
    div()
        .id(SharedString::from(format!("tool-toggle-{}", call_id.as_str())))
        .flex()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .rounded(px(RADIUS_CONTROL))
        .text_xs()
        .text_color(t.dim)
        .cursor_pointer()
        .hover(|style| style.bg(t.hover).text_color(t.text))
        .child(div().flex_shrink_0().child(status))
        .child(render_app_icon(category, 14.0, t.dim))
        .child(div().flex_1().min_w_0().truncate().child(SharedString::from(title)))
        .children(delta.filter(|&(a, r)| a > 0 || r > 0).map(|(added, removed)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .py(px(1.))
                .rounded(px(RADIUS_CHIP))
                .bg(t.surface_subtle)
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .child(div().text_color(t.ok).child(format!("+{added}")))
                .child(div().text_color(t.bad).child(format!("−{removed}")))
        }))
        .child(spring_chevron(
            SharedString::from(format!("tool-chev-{}", call_id.as_str())),
            expanded,
            t.faint,
            animate_motion,
        ))
        .on_click(move |_, _, cx| {
            let _ = entity.update(cx, |store, cx| {
                if !store.expanded_tools.remove(&call_id) {
                    store.expanded_tools.insert(call_id.clone());
                }
                cx.notify();
            });
        })
}

/// spawn_subagent 的 fork 徽标后缀。
fn fork_suffix(name: &str, args: Option<&serde_json::Value>) -> &'static str {
    let is_fork = name == "spawn_teammate"
        && args
            .and_then(|args| args.get("mode"))
            .and_then(|mode| mode.as_str())
            == Some("fork");
    if is_fork { " · 继承历史" } else { "" }
}

/// 参数标量摘要:key=value 拼接,字符串值截 72 字。
fn args_summary(args: &serde_json::Value) -> Option<String> {
    let object = args.as_object()?;
    let parts: Vec<String> = object
        .iter()
        .filter_map(|(key, value)| {
            let rendered = match value {
                serde_json::Value::String(text) => {
                    let text = text.trim();
                    if text.is_empty() {
                        return None;
                    }
                    let capped: String = text.chars().take(72).collect();
                    format!(
                        "{capped}{}",
                        if text.chars().count() > 72 { "…" } else { "" }
                    )
                }
                serde_json::Value::Number(number) => number.to_string(),
                serde_json::Value::Bool(flag) => flag.to_string(),
                _ => return None,
            };
            Some(format!("{key}={rendered}"))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("  "))
}

/// D1-1 §6.1：优先消费结构化 `tool.view`（ToolArtifactView）携带的权威文本
/// 内容——文本猜测解析（serde_json 信封探测）的替代数据源。
fn tool_view_output_text(store: &SessionStore, tool: &ToolCallView) -> Option<String> {
    let view = tool.view.as_ref()?;
    if matches!(view, ToolArtifactView::ExploreMap { .. }) {
        // ExploreMap 由 `explore_map_body` 渲染结构化视图，绝不把 24K 原文砸进时间线。
        return Some(String::new());
    }
    let content = match view {
        ToolArtifactView::FileRead { content, .. } => Some(content),
        ToolArtifactView::FileMutation { diff, .. } => Some(diff),
        ToolArtifactView::ExecOutput { output, .. } => Some(output),
        ToolArtifactView::WebDocument { content, .. } => Some(content),
        ToolArtifactView::External { payload, .. } => Some(payload),
        _ => None,
    }?;
    Some(store.content_text(content))
}

fn explore_map_body(tool: &ToolCallView, t: &Palette) -> Option<Div> {
    let Some(ToolArtifactView::ExploreMap {
        manifests,
        hotspots,
        ..
    }) = tool.view.as_ref()
    else {
        return None;
    };
    if manifests.is_empty() && hotspots.is_empty() {
        return None;
    }
    let mut card = div()
        .flex()
        .flex_col()
        .gap_2()
        .px_2p5()
        .py_2()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle);
    if !manifests.is_empty() {
        let mut group = div().flex().flex_col().gap_0p5();
        group = group.child(div().text_xs().text_color(t.faint).child("Manifests"));
        for entry in manifests {
            group = group.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_color(t.text)
                            .child(SharedString::from(entry.path.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.faint)
                            .child(SharedString::from(entry.summary.clone())),
                    ),
            );
        }
        card = card.child(group);
    }
    if !hotspots.is_empty() {
        let mut group = div().flex().flex_col().gap_1();
        group = group.child(div().text_xs().text_color(t.faint).child("热点文件"));
        for entry in hotspots {
            let meta = if entry.refs > 0 {
                format!("{}L · refs {}", entry.lines, entry.refs)
            } else {
                format!("{}L", entry.lines)
            };
            group = group.child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                    .text_color(t.text)
                                    .child(SharedString::from(entry.path.clone())),
                            )
                            .child(
                                div()
                                    .text_color(t.faint)
                                    .child(SharedString::from(meta)),
                            ),
                    )
                    .children((!entry.summary.is_empty()).then(|| {
                        div()
                            .truncate()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(entry.summary.clone()))
                    })),
            );
        }
        card = card.child(group);
    }
    Some(card)
}

/// D1-1 §6.1：5 字段脱敏失败卡（stage / code / retryable / summary /
/// recovery_hint）——物理无内部原因链字段，直接投影，零文本猜测。
fn tool_failure_body(tool: &ToolCallView, t: &Palette) -> Option<Div> {
    let failure = tool.failure.as_ref()?;
    let retryable = if failure.retryable { "可重试" } else { "不可重试" };
    let mut card = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_2p5()
        .py_1p5()
        .rounded(px(RADIUS_CONTROL))
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle);
    card = card.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(RADIUS_CHIP))
                    .bg(t.bad)
                    .text_xs()
                    .text_color(t.card)
                    .child(SharedString::from(failure.stage.clone())),
            )
            .child(
                div()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(failure.code.clone())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(t.faint)
                    .child(SharedString::from(retryable)),
            ),
    );
    card = card.child(
        div()
            .text_xs()
            .text_color(t.dim)
            .child(SharedString::from(failure.summary.clone())),
    );
    if let Some(hint) = failure
        .recovery_hint
        .as_deref()
        .filter(|hint| !hint.is_empty())
    {
        card = card.child(
            div()
                .text_xs()
                .text_color(t.accent)
                .child(SharedString::from(format!("恢复提示: {hint}"))),
        );
    }
    Some(card)
}

/// D1-1 §6.1：17 变体结构化明细行（键值对投影；正文类内容由输出区/既有
/// 卡面承载，这里只补结构化元数据，替代文本猜测）。
fn tool_view_detail_lines(tool: &ToolCallView) -> Vec<(String, String)> {
    let Some(view) = tool.view.as_ref() else {
        return Vec::new();
    };
    let mut lines: Vec<(String, String)> = Vec::new();
    match view {
        ToolArtifactView::FileRead { path, line_count, .. } => {
            lines.push(("文件".into(), path.clone()));
            if let Some(count) = line_count {
                lines.push(("行数".into(), count.to_string()));
            }
        }
        ToolArtifactView::FileMutation { path, op, lines_added, lines_removed, .. } => {
            lines.push(("文件".into(), path.clone()));
            lines.push(("操作".into(), format!("{op:?}")));
            lines.push(("变更".into(), format!("+{lines_added} / -{lines_removed}")));
        }
        ToolArtifactView::ImageArtifact { source, mime, .. } => {
            lines.push(("来源".into(), source.clone()));
            lines.push(("类型".into(), mime.clone()));
        }
        ToolArtifactView::SearchHits { query, hits, total_matches } => {
            lines.push(("查询".into(), query.clone()));
            let total = total_matches.map(|n| n.to_string()).unwrap_or_else(|| hits.len().to_string());
            lines.push(("命中".into(), format!("{} 条（共 {total}）", hits.len())));
        }
        ToolArtifactView::ExecOutput { exit_code, yielded, .. } => {
            if let Some(code) = exit_code {
                lines.push(("退出码".into(), code.to_string()));
            }
            if *yielded {
                lines.push(("状态".into(), "已交还模型（长驻命令）".into()));
            }
        }
        ToolArtifactView::SubagentOp { op, session_id, name, summary, .. } => {
            lines.push(("动作".into(), format!("{op:?}")));
            lines.push(("子代理".into(), name.clone().unwrap_or_else(|| session_id.clone())));
            lines.push(("摘要".into(), summary.clone()));
        }
        ToolArtifactView::TaskBoardOp { op, task_id, summary } => {
            lines.push(("动作".into(), format!("{op:?}")));
            lines.push(("任务".into(), task_id.clone()));
            lines.push(("摘要".into(), summary.clone()));
        }
        ToolArtifactView::WorktreeOp { op, worktree_id, branch, summary } => {
            lines.push(("动作".into(), format!("{op:?}")));
            if let Some(id) = worktree_id {
                lines.push(("worktree".into(), id.clone()));
            }
            if let Some(branch) = branch {
                lines.push(("分支".into(), branch.clone()));
            }
            lines.push(("摘要".into(), summary.clone()));
        }
        ToolArtifactView::GoalState { status, summary } => {
            lines.push(("目标".into(), format!("{status} — {summary}")));
        }
        ToolArtifactView::AskCard { question_count, document_preview } => {
            lines.push(("问题".into(), question_count.to_string()));
            if !document_preview.is_empty() {
                lines.push(("预览".into(), document_preview.clone()));
            }
        }
        ToolArtifactView::WebDocument { url, .. } => {
            lines.push(("URL".into(), url.clone()));
        }
        ToolArtifactView::SkillListing { names, resources, entries } => {
            lines.push((
                "技能".into(),
                format!("{} 项 · 资源 {} · 条目 {}", names.len(), resources.len(), entries.len()),
            ));
        }
        ToolArtifactView::SurfaceAck { surface_id, revision } => {
            lines.push(("surface".into(), surface_id.clone()));
            lines.push((
                if *revision > 0 { "修订" } else { "状态" }.into(),
                if *revision > 0 { revision.to_string() } else { "已应用".into() },
            ));
        }
        ToolArtifactView::McpCatalog { servers } => {
            lines.push(("MCP 服务".into(), format!("{} 个", servers.len())));
        }
        ToolArtifactView::ControlAck { tool, message } => {
            lines.push(("工具".into(), tool.clone()));
            lines.push(("回执".into(), message.clone()));
        }
        ToolArtifactView::ExploreMap {
            root,
            query,
            files_scanned,
            files_parsed,
            total_bytes,
            truncated,
            languages,
            ..
        } => {
            let size = if *total_bytes >= 1024 * 1024 {
                format!("{:.1} MiB", *total_bytes as f64 / (1024.0 * 1024.0))
            } else if *total_bytes >= 1024 {
                format!("{:.1} KiB", *total_bytes as f64 / 1024.0)
            } else {
                format!("{total_bytes} B")
            };
            let suffix = if *truncated { "（已截断）" } else { "" };
            lines.push((
                "扫描".into(),
                format!("{root} · {files_scanned} 文件 · {files_parsed} 解析 · {size}{suffix}"),
            ));
            if !languages.is_empty() {
                let summary = languages
                    .iter()
                    .map(|l| format!("{} {}", l.label, l.count))
                    .collect::<Vec<_>>()
                    .join(" · ");
                lines.push(("语言".into(), summary));
            }
            if let Some(q) = query.as_deref().filter(|q| !q.is_empty()) {
                lines.push(("聚焦".into(), q.to_owned()));
            }
        }
        ToolArtifactView::External { server, tool: ext_tool, preview, .. } => {
            lines.push(("来源".into(), format!("{server} / {ext_tool}")));
            if !preview.is_empty() {
                lines.push(("预览".into(), preview.clone()));
            }
        }
        ToolArtifactView::TodoSnapshot { items } => {
            lines.push(("清单".into(), format!("{} 项", items.len())));
        }
    }
    lines
}

fn tool_card(
    cx: &gpui_kit::App,
    store: &SessionStore,
    entity: &Entity<SessionStore>,
    tool: &ToolCallView,
    t: &Palette,
    tail_max: usize,
) -> Div {
    let name = tool.tool_name.as_str();
    let args = tool_args(store, tool);
    let exec = store
        .exec_sessions
        .iter()
        .find(|exec| {
            exec.origin_call_id.as_ref() == Some(&tool.tool_call_id)
                || (name == "write_stdin"
                    && args
                        .as_ref()
                        .and_then(|a| a.get("exec_session_id")?.as_str())
                        == Some(exec.exec_session_id.as_str()))
        });
    let is_exec = exec.is_some() || name == "exec_command";
    let command = if let Some(exec) = exec {
        Some(exec.command.as_str())
    } else if is_exec {
        args.as_ref().and_then(|args| args.get("cmd")?.as_str())
    } else {
        None
    };
    let (status, status_color) = if let Some(exec) = exec {
        exec_state_label(&exec.state, t)
    } else {
        (state_label(tool.status), state_color(tool.status, t))
    };
    let description = tool_description(tool);
    let fork_suffix = fork_suffix(name, args.as_ref());
    let title = if let Some(description) = description {
        if is_exec {
            format!("{description}  ·  {status}")
        } else {
            format!("{description}  ·  {name}  ·  {status}{fork_suffix}")
        }
    } else if let Some(command) = command {
        let command = command.replace(['\r', '\n'], " ");
        format!("$ {command}  ·  {status}")
    } else if let Some(summary) = tool_summary(store, name, tool.status) {
        format!("{summary}{fork_suffix}")
    } else {
        format!("{name}  ·  {status}{fork_suffix}")
    };
    if tool_status_only(name) {
        return tool_status_line(name, title, tool.status, t);
    }
    let expanded = store.expanded_tools.contains(&tool.tool_call_id);
    let delta = tool
        .code_delta
        .as_ref()
        .map(|d| (d.lines_added as usize, d.lines_removed as usize));
    let animate_motion = effective_motion(cx) != MotionLevel::Off;
    let shell = args.as_ref().and_then(|args| args.get("shell")?.as_str());
    let category = tool_exec_icon(name, is_exec, command, shell);
    let header = tool_toggle(
        entity,
        &tool.tool_call_id,
        expanded,
        tool_status_icon(&tool.tool_call_id, tool.status, t),
        category,
        title,
        delta,
        animate_motion,
        t,
    );
    if !expanded {
        return div().child(header);
    }

    // 展开卡:圆角卡片 + 顶部柔和头栏 + 状态 pill。
    let mut card = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .max_w_full()
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(t.border_subtle)
        .bg(t.card)
        .shadow(shadow_card(t))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_1p5()
                .py_1()
                .rounded_t(px(RADIUS_CARD - 1.0))
                .bg(t.surface_subtle)
                .border_b_1()
                .border_color(t.border_subtle)
                .child(div().flex_1().min_w_0().child(header))
                .child(qaqh_gpui_kit::kit::pill(status, status_color, t)),
        );

    let mut body = div().flex().flex_col().gap_2().p_3().min_w_0();
    // D1-1 §6.1:失败卡优先(5 字段脱敏投影),其后是结构化明细行。
    if let Some(failure_card) = tool_failure_body(tool, t) {
        body = body.child(failure_card);
    }
    let detail_lines = tool_view_detail_lines(tool);
    if !detail_lines.is_empty() {
        let mut details = div().flex().flex_col().gap_0p5();
        for (label, value) in detail_lines {
            details = details.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .min_w_16()
                            .text_color(t.faint)
                            .child(SharedString::from(label)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.dim)
                            .child(SharedString::from(value)),
                    ),
            );
        }
        body = body.child(details);
    }
    if let Some(explore_card) = explore_map_body(tool, t) {
        body = body.child(explore_card);
    }
    if let Some(ToolArtifactView::ImageArtifact {
        mime,
        image: ContentRef::Blob { hash, len },
        ..
    }) = tool.view.as_ref()
    {
        let image_ref = ImageRefView {
            hash: *hash,
            len: *len,
            mime_type: mime.clone(),
        };
        let weak_img = entity.downgrade();
        let lightbox_ref = image_ref.clone();
        body = body.child(
            div()
                .id(SharedString::from(format!("tool-img-{}", tool.tool_call_id)))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = weak_img.update(cx, |store, cx| {
                        store.attachment_state.open_lightbox(lightbox_ref.clone());
                        cx.notify();
                    });
                })
                .child(qaqh_gpui_render::media::preview(
                    &image_ref,
                    store.blobs.get(hash),
                )),
        );
    }
    if !is_exec && let Some(args) = &args {
        body = body.children(args_summary(args).map(|summary| {
            div()
                .px_2p5()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .bg(t.surface_subtle)
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.dim)
                .truncate()
                .child(SharedString::from(summary))
        }));
    }
    let raw_output: String = if let Some(exec) = exec {
        store
            .exec_output_tail
            .iter()
            .find(|(id, end, text)| {
                id == &exec.exec_session_id
                    && !text.is_empty()
                    && (*end > exec.next_offset || exec.output_preview.is_empty())
            })
            .map_or_else(
                || exec.output_preview.clone(),
                |(_, _, text)| text.clone(),
            )
    } else if is_terminal_status(tool.status) {
        tool.output
            .as_ref()
            .map(|content| store.content_text(content))
            .unwrap_or_default()
    } else {
        store
            .output_tail
            .iter()
            .find(|(call_id, _)| call_id == &tool.tool_call_id)
            .map(|(_, tail)| tail.clone())
            .unwrap_or_default()
    };
    // D1-1 §6.1:优先消费结构化 tool.view 的权威内容,彻底删除输出信封的
    // serde_json 文本猜测解析(RingingV3 初心:前端只做薄投影)。
    let output = tool_view_output_text(store, tool).unwrap_or(raw_output);
    let (output, truncated) = utf8_tail(&output, tail_max);
    if !output.is_empty() {
        body = body.child(
            div()
                .id(SharedString::from(format!("tool-output-{}", tool.tool_call_id.as_str())))
                .max_h(px(240.))
                .overflow_y_scroll()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .px_3()
                .py_2()
                .rounded(px(RADIUS_CONTROL))
                .bg(t.code_bg)
                .text_color(t.dim)
                .min_w_0()
                .child(SharedString::from(if truncated {
                    format!("…{output}")
                } else {
                    output.to_string()
                })),
        );
        if truncated {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(t.faint)
                    .child("(仅显示输出尾部)"),
            );
        }
    }
    if let Some(exec) = exec
        && !exec.finished
    {
        let id = exec.exec_session_id.as_str().to_owned();
        let control = |terminate| {
            let entity = entity.downgrade();
            let exec_id = exec.exec_session_id.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                let _ = entity.update(cx, |store, _| store.exec_control(exec_id.clone(), terminate));
            }
        };
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(action_button(
                    cx,
                    format!("exec-int-{id}"),
                    "中断",
                    t.warn,
                    control(false),
                    t,
                ))
                .child(action_button(
                    cx,
                    format!("exec-term-{id}"),
                    "终止",
                    t.bad,
                    control(true),
                    t,
                )),
        );
    }
    if let Some(exec) = exec {
        let exec_id = exec.exec_session_id.as_str().to_owned();
        let exec_handle = exec.exec_session_id.clone();
        let entity = entity.downgrade();
        body = body.child(
            div()
                .id(SharedString::from(format!(
                    "exec-open-terminal-{}",
                    exec_id
                )))
                .self_start()
                .px_2p5()
                .py_1()
                .rounded(px(RADIUS_CHIP))
                .bg(t.accent_soft)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .text_color(t.accent)
                .hover(|style| style.bg(t.accent_bg))
                .child("在执行终端面板中查看 →")
                .on_click(move |_, _, cx| {
                    let _ = entity.update(cx, |store, cx| {
                        crate::code_panel::open_background(store, Some(exec_handle.clone()), cx);
                    });
                }),
        );
    }
    card = card.child(body);
    card
}

/// 连续成功工具调用「无框轨迹脊柱」:Antigravity 极简紧凑行 + 1px 左侧脊柱 + MotionReveal 弹簧展开。
fn tool_burst_card(
    window: &mut Window,
    cx: &mut gpui_kit::App,
    entity: &Entity<SessionStore>,
    group_id: usize,
    indices: &[usize],
    t: &Palette,
    tail_max: usize,
) -> Div {
    let animate_motion = effective_motion(cx) != MotionLevel::Off;
    let (expanded, summary) = {
        let store = entity.read(cx);
        (
            store.expanded_groups.contains(&group_id),
            summarize_burst(store, indices),
        )
    };
    let weak = entity.downgrade();
    let header = div()
        .id(SharedString::from(format!("tool-burst-{group_id}")))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |store, cx| {
                if !store.expanded_groups.remove(&group_id) {
                    store.expanded_groups.insert(group_id);
                }
                cx.notify();
            });
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .with_size(Size::XSmall)
                        .text_color(t.ok),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.dim)
                        .truncate()
                        .child(SharedString::from(summary)),
                ),
        )
        .child(spring_chevron(
            SharedString::from(format!("burst-chev-{group_id}")),
            expanded,
            t.faint,
            animate_motion,
        ));

    let entity_for_spine = entity.clone();
    let indices_owned = indices.to_vec();
    let t_copy = *t;
    let revealed = accordion_reveal(
        SharedString::from(format!("burst-reveal-{group_id}")),
        expanded,
        window,
        cx,
        move |cx| {
            let store = entity_for_spine.read(cx);
            let mut spine = div()
                .mt_1()
                .ml_2p5()
                .pl_3()
                .border_l_1()
                .border_color(t_copy.border_subtle)
                .flex()
                .flex_col()
                .gap_1();
            for &idx in &indices_owned {
                if let Some(call_id) = store
                    .entries
                    .get(idx)
                    .filter(|block| block.kind == BlockKind::ToolCall)
                    .and_then(|block| block.tool_call_id.as_ref())
                    && let Some(tool) = store.tools.iter().find(|tool| &tool.tool_call_id == call_id)
                {
                    spine = spine.child(tool_card(
                        cx,
                        store,
                        &entity_for_spine,
                        tool,
                        &t_copy,
                        tail_max,
                    ));
                }
            }
            spine.into_any_element()
        },
    );

    div()
        .flex()
        .flex_col()
        .child(header)
        .children(revealed)
}

fn format_elapsed_cn(ms: u64, live: bool) -> Option<String> {
    if ms == 0 && !live {
        return None;
    }
    if ms < 1_000 {
        return Some(if live {
            "0秒".to_owned()
        } else {
            format!("{ms}ms")
        });
    }
    let secs = ms / 1_000;
    if secs < 60 {
        Some(format!("{secs}秒"))
    } else if secs < 3_600 {
        Some(format!("{}分{}秒", secs / 60, secs % 60))
    } else {
        Some(format!("{}小时{}分", secs / 3_600, (secs % 3_600) / 60))
    }
}

fn work_trace_elapsed_ms(
    store: &SessionStore,
    trace_key: &str,
    indices: &[usize],
    is_live: bool,
) -> Option<u64> {
    if is_live {
        return store
            .trace_started_at
            .get(trace_key)
            .map(|started| started.elapsed().as_millis() as u64);
    }
    if let Some(&ms) = store.trace_elapsed_ms.get(trace_key) {
        return Some(ms);
    }
    let mut min_start: Option<i64> = None;
    let mut max_end: Option<i64> = None;
    let mut gen_ms: u64 = 0;
    for &idx in indices {
        match store.entries.get(idx) {
            Some(block) if block.kind == BlockKind::ToolCall => {
                if let Some(tool) = block.tool_call_id.as_ref().and_then(|id| find_tool(store, id))
                    && let Some(metrics) = &tool.metrics
                {
                    let started = metrics.started_at_ms as i64;
                    let finished = if metrics.finished_at_ms == 0 {
                        started
                    } else {
                        metrics.finished_at_ms as i64
                    };
                    min_start = Some(min_start.map_or(started, |v| v.min(started)));
                    max_end = Some(max_end.map_or(finished, |v| v.max(finished)));
                }
            }
            Some(block) if block.generated_ms.is_some() => {
                gen_ms = gen_ms.saturating_add(block.generated_ms.unwrap_or_default());
            }
            _ => {}
        }
    }
    if let (Some(s), Some(e)) = (min_start, max_end)
        && e >= s
    {
        return Some((e - s).max(0) as u64);
    }
    (gen_ms > 0).then_some(gen_ms)
}

fn render_arg_stream_item(
    store: &SessionStore,
    entity: &Entity<SessionStore>,
    stream: &ArgStream,
    animate_motion: bool,
    t: &Palette,
) -> AnyElement {
    let ArgStream {
        call_id,
        tool_name,
        text,
        lines,
        target_files,
        args_complete,
    } = stream;
    let streaming_description = extract_streaming_description(text);
    if tool_status_only(tool_name) {
        let title = streaming_description
            .or_else(|| tool_summary(store, tool_name, ToolCallStatus::Pending))
            .unwrap_or_else(|| format!("正在准备 {tool_name}"));
        return tool_status_line(tool_name, title, ToolCallStatus::Pending, t).into_any_element();
    }
    let mut title = streaming_description
        .map(|desc| format!("{desc}  ·  {tool_name}"))
        .unwrap_or_else(|| format!("正在准备 {tool_name}"));
    if !target_files.is_empty() {
        title.push_str(&format!("  · {}", target_files.join(", ")));
    }
    if *args_complete {
        title.push_str("  · 参数已就绪");
    }
    let delta = lines.map(|(added, removed)| (added as usize, removed as usize));
    let parsed_args = (*args_complete)
        .then(|| serde_json::from_str::<serde_json::Value>(text).ok())
        .flatten();
    let stream_cmd = parsed_args
        .as_ref()
        .and_then(|args| args.get("cmd")?.as_str());
    let stream_shell = parsed_args
        .as_ref()
        .and_then(|args| args.get("shell")?.as_str());
    let expanded = store.expanded_tools.contains(call_id);
    div()
        .child(tool_toggle(
            entity,
            call_id,
            expanded,
            tool_status_icon(call_id, ToolCallStatus::Running, t),
            tool_exec_icon(
                tool_name,
                tool_name == "exec_command",
                stream_cmd,
                stream_shell,
            ),
            title,
            delta,
            animate_motion,
            t,
        ))
        .children(expanded.then(|| {
            div()
                .px_3()
                .py_1p5()
                .rounded(px(RADIUS_CHIP))
                .bg(t.code_bg)
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.dim)
                .max_h(px(240.))
                .id(SharedString::from(format!("arg-stream-{}", call_id.as_str())))
                .overflow_y_scroll()
                .child(SharedString::from(text.clone()))
        }))
        .into_any_element()
}

/// 折叠模式下的「工作过程有限视窗」:
/// - 进行中默认展开为固定上限高度(224px)内部可滚动视窗 + 上下渐隐遮罩 + 实时计时;
/// - 收口后默认折叠为单行摘要 + 耗时,随时可手风琴展开回看历史步骤。
#[allow(clippy::too_many_arguments)]
fn work_trace_card(
    window: &mut Window,
    cx: &mut gpui_kit::App,
    entity: &Entity<SessionStore>,
    trace_key: String,
    indices: &[usize],
    attach_live_tail: bool,
    completed_todos: Option<Vec<crate::store::TodoRow>>,
    t: &Palette,
    ty: &settings::Typography,
    tail_max: usize,
) -> Div {
    let animate_motion = effective_motion(cx) != MotionLevel::Off;
    let (expanded, summary, live_phrase, elapsed_label, scroll_handle) = {
        let store = entity.read(cx);
        let expanded = if attach_live_tail {
            !store.collapsed_traces.contains(&trace_key)
        } else {
            store.expanded_traces.contains(&trace_key)
        };
        let summary = summarize_work_trace(
            store,
            indices,
            attach_live_tail,
            is_trace_foldable_tool_view,
        );
        let live_phrase = attach_live_tail.then(|| live_work_phrase(store));
        let elapsed_label = work_trace_elapsed_ms(store, &trace_key, indices, attach_live_tail)
            .and_then(|ms| format_elapsed_cn(ms, attach_live_tail));
        let scroll_handle = store
            .trace_scroll_handles
            .get(&trace_key)
            .cloned()
            .unwrap_or_else(ScrollHandle::new);
        (expanded, summary, live_phrase, elapsed_label, scroll_handle)
    };

    let weak = entity.downgrade();
    let toggle_key = trace_key.clone();
    let header_title: AnyElement = if attach_live_tail {
        let phrase = live_phrase.unwrap_or_else(|| "推进步骤".to_owned());
        let mut row = div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .flex_1()
            .child(shimmer_label(
                SharedString::from(format!("trace-shimmer-{trace_key}")),
                phrase.clone(),
                t,
            ));
        if let Some(dur) = &elapsed_label {
            row = row
                .child(div().text_xs().text_color(t.faint).child("·"))
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(dur.clone())),
                );
        }
        let show_summary = !summary.is_empty()
            && summary != phrase
            && !summary.starts_with(&phrase);
        if show_summary {
            row = row
                .child(div().text_xs().text_color(t.faint).child("·"))
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .truncate()
                        .child(SharedString::from(summary)),
                );
        }
        row.into_any_element()
    } else {
        let mut row = div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.dim)
                    .truncate()
                    .child(SharedString::from(summary)),
            );
        if let Some(dur) = &elapsed_label {
            row = row
                .child(div().text_xs().text_color(t.faint).child("·"))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.faint)
                        .child(SharedString::from(dur.clone())),
                );
        }
        row.into_any_element()
    };

    let header = div()
        .id(SharedString::from(format!("work-trace-{trace_key}")))
        .flex()
        .items_center()
        .gap_1p5()
        .py_1()
        .px_1()
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |store, cx| {
                if attach_live_tail {
                    if !store.collapsed_traces.remove(&toggle_key) {
                        store.collapsed_traces.insert(toggle_key.clone());
                    }
                } else if !store.expanded_traces.remove(&toggle_key) {
                    store.expanded_traces.insert(toggle_key.clone());
                }
                cx.notify();
            });
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .child(if attach_live_tail {
                    live_dot(t.accent, true)
                } else {
                    Icon::new(IconName::CircleCheck)
                        .with_size(Size::XSmall)
                        .text_color(t.ok)
                        .into_any_element()
                })
                .child(header_title),
        )
        .children(completed_todos.map(|todos| {
            crate::inline_todo::completed_badge(
                SharedString::from(format!("trace-todo-{trace_key}")),
                todos,
                t,
                cx,
            )
        }))
        .child(spring_chevron(
            SharedString::from(format!("trace-chev-{trace_key}")),
            expanded,
            t.faint,
            animate_motion,
        ));

    let entity_for_body = entity.clone();
    let indices_owned = indices.to_vec();
    let t_copy = *t;
    let ty_copy = *ty;
    let key_for_body = trace_key.clone();

    let mut body_rows = Vec::new();
    if expanded {
        enum TraceSlot {
            EntryTool(ToolCallId),
            Assistant {
                kind: BlockKind,
                source: AssistantSource,
                live: bool,
                section: usize,
                block_id: BlockId,
            },
            ArgStream(usize),
            UnrefTool(ToolCallId),
        }

        let slots: Vec<TraceSlot> = {
            let store = entity_for_body.read(cx);
            let mut slots = Vec::new();
            for &idx in &indices_owned {
                match store.entries.get(idx) {
                    Some(block) if block.kind == BlockKind::ToolCall => {
                        if let Some(call_id) = block.tool_call_id.as_ref() {
                            slots.push(TraceSlot::EntryTool(call_id.clone()));
                        }
                    }
                    Some(block) if matches!(block.kind, BlockKind::Answer | BlockKind::Reasoning) => {
                        slots.push(TraceSlot::Assistant {
                            kind: block.kind,
                            source: AssistantSource::Entry(idx),
                            live: false,
                            section: idx * 2,
                            block_id: block.block_id.clone(),
                        });
                    }
                    _ => {}
                }
            }
            if attach_live_tail {
                for (i, (block_id, kind, text)) in store.streaming.iter().enumerate() {
                    if *kind != BlockKind::Answer && has_assistant_text(*kind, text) {
                        slots.push(TraceSlot::Assistant {
                            kind: *kind,
                            source: AssistantSource::Streaming(i),
                            live: true,
                            section: i * 2 + 1,
                            block_id: block_id.clone(),
                        });
                    }
                }
                for i in 0..store.arg_stream.len() {
                    slots.push(TraceSlot::ArgStream(i));
                }
                let referenced: HashSet<&ToolCallId> =
                    store.entries.iter().filter_map(|block| block.tool_call_id.as_ref()).collect();
                for tool in &store.tools {
                    if is_live_unreferenced_tool(&referenced, tool)
                        && is_trace_foldable_tool_view(store, tool)
                    {
                        slots.push(TraceSlot::UnrefTool(tool.tool_call_id.clone()));
                    }
                }
            }
            slots
        };

        for slot in slots {
            match slot {
                TraceSlot::EntryTool(call_id) | TraceSlot::UnrefTool(call_id) => {
                    let store = entity_for_body.read(cx);
                    if let Some(tool) = find_tool(store, &call_id) {
                        body_rows.push(
                            tool_card(cx, store, &entity_for_body, tool, &t_copy, tail_max)
                                .into_any_element(),
                        );
                    }
                }
                TraceSlot::Assistant {
                    kind,
                    source,
                    live,
                    section,
                    block_id,
                } => {
                    body_rows.push(assistant_section(
                        window,
                        cx,
                        &kind,
                        source,
                        live,
                        section,
                        &block_id,
                        &entity_for_body,
                        &t_copy,
                        &ty_copy,
                    ));
                }
                TraceSlot::ArgStream(i) => {
                    let store = entity_for_body.read(cx);
                    if let Some(stream) = store.arg_stream.get(i) {
                        body_rows.push(render_arg_stream_item(
                            store,
                            &entity_for_body,
                            stream,
                            animate_motion,
                            &t_copy,
                        ));
                    }
                }
            }
        }
    }

    let revealed = accordion_reveal(
        SharedString::from(format!("trace-reveal-{trace_key}")),
        expanded,
        window,
        cx,
        move |_cx| {
            let scroll_list = div()
                .id(SharedString::from(format!("trace-scroll-{key_for_body}")))
                .max_h(px(320.))
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&scroll_handle)
                .py_1()
                .pr_2p5()
                .flex()
                .flex_col()
                .gap_0p5()
                .children(body_rows.into_iter().map(|row| div().flex_shrink_0().child(row)));

            div()
                .relative()
                .mt_0p5()
                .pl_1()
                .vertical_scrollbar(&scroll_handle)
                .child(scroll_list)
                .child(
                    top_fade_mask(t_copy.stage, 12.)
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0(),
                )
                .child(
                    bottom_fade_mask(t_copy.stage, 12.)
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0(),
                )
                .into_any_element()
        },
    );

    div()
        .flex()
        .flex_col()
        .child(header)
        .children(revealed)
}

/// Provider 重试横幅:居中圆角警示胶囊。
pub(crate) fn provider_retry_banner(store: &SessionStore, t: &Palette) -> Option<Div> {
    let retry = store.provider_retry.as_ref()?;
    Some(
        div()
            .mx_4()
            .mb_1p5()
            .px_3()
            .py_1p5()
            .rounded(px(RADIUS_CONTROL))
            .bg(soft(t.warn, 0.12))
            .border_1()
            .border_color(soft(t.warn, 0.25))
            .flex()
            .items_center()
            .gap_2()
            .child(live_dot(t.warn, true))
            .child(
                div()
                    .text_xs()
                    .text_color(t.warn)
                    .child(SharedString::from(format!(
                        "模型请求重试中 ({}/{}) · {}s 后重试 · {}",
                        retry.attempt, retry.max_attempts, retry.delay_secs, retry.error
                    ))),
            ),
    )
}

fn is_terminal_status(status: ToolCallStatus) -> bool {
    matches!(
        status,
        ToolCallStatus::Succeeded
            | ToolCallStatus::Failed
            | ToolCallStatus::Cancelled
            | ToolCallStatus::Indeterminate
    )
}

fn has_assistant_text(kind: BlockKind, text: &str) -> bool {
    matches!(kind, BlockKind::Answer | BlockKind::Reasoning) && !text.trim().is_empty()
}

fn hidden_timeline_entry(store: &SessionStore, block: &BlockView) -> bool {
    match block.kind {
        BlockKind::ToolResult => true,
        BlockKind::Answer | BlockKind::Reasoning => {
            !has_assistant_text(block.kind, &content_text(store, &block.content))
        }
        BlockKind::System => content_text(store, &block.content).trim().is_empty(),
        BlockKind::User | BlockKind::ToolCall => false,
    }
}

/// 思考链路折叠头:Antigravity 无框行 + Sparkles 图标 + 流式中性扫光文字 + 物理弹簧箭头。
fn thinking_toggle(
    entity: &Entity<SessionStore>,
    block_id: &BlockId,
    expanded: bool,
    live: bool,
    title: String,
    animate_motion: bool,
    t: &Palette,
) -> gpui_kit::Stateful<Div> {
    let entity = entity.downgrade();
    let block_id = block_id.clone();
    let label_el: AnyElement = if live && !expanded {
        shimmer_label(
            format!("thinking-shimmer-{}", block_id.as_str()),
            "正在深度思考…",
            t,
        )
    } else {
        div()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.dim)
            .truncate()
            .child(SharedString::from(title))
            .into_any_element()
    };

    div()
        .id(SharedString::from(format!("thinking-toggle-{}", block_id.as_str())))
        .self_start()
        .max_w_full()
        .flex()
        .items_center()
        .gap_1p5()
        .px_1p5()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .child(
            Icon::new(IconName::Sparkles)
                .with_size(Size::XSmall)
                .text_color(if live { t.text } else { t.dim }),
        )
        .child(div().min_w_0().flex_1().child(label_el))
        .child(spring_chevron(
            SharedString::from(format!("think-chev-{}", block_id.as_str())),
            expanded,
            t.faint,
            animate_motion,
        ))
        .on_click(move |_, _, cx| {
            let _ = entity.update(cx, |store, cx| {
                if !store.expanded_thinking.remove(&block_id) {
                    store.expanded_thinking.insert(block_id.clone());
                }
                cx.notify();
            });
        })
}

#[derive(Clone, Copy)]
enum AssistantSource {
    Entry(usize),
    Streaming(usize),
}

fn assistant_source_text(store: &SessionStore, source: AssistantSource) -> String {
    match source {
        AssistantSource::Entry(idx) => match store.entries.get(idx) {
            Some(block) => content_text(store, &block.content),
            None => String::new(),
        },
        AssistantSource::Streaming(idx) => store
            .streaming
            .get(idx)
            .map(|(_, _, text)| text.clone())
            .unwrap_or_default(),
    }
}

/// 标准正文阅读轨(最宽 880px,窄屏或分栏压缩时自动收缩),表格破栏块以外的所有元素统一走此轨道居中。
fn timeline_top_banners(
    store: &SessionStore,
    entity: &Entity<SessionStore>,
    t: &Palette,
    ty: &settings::Typography,
) -> Option<AnyElement> {
    let show_older = store.transcript_before_ord.is_some_and(|ord| ord > 1);
    let compaction = store.pinned_compaction.as_ref();
    if !show_older && compaction.is_none() {
        return None;
    }

    let mut children: Vec<AnyElement> = Vec::new();
    if show_older {
        let loading = store.transcript_loading;
        let label = if loading {
            "正在加载更早历史…"
        } else {
            "加载更早历史"
        };
        let entity_for_click = entity.clone();
        let pill = div()
            .id("timeline-load-older")
            .px_3()
            .py_1()
            .rounded_full()
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.surface_subtle)
            .text_xs()
            .text_color(if loading { t.faint } else { t.dim })
            .when(!loading, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(t.hover).text_color(t.text))
                    .on_click(move |_, _, cx| {
                        entity_for_click.update(cx, |store, cx| {
                            store.request_older();
                            cx.notify();
                        });
                    })
            })
            .child(label);
        children.push(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(pill)
                .into_any_element(),
        );
    }

    if let Some(compaction) = compaction {
        let expanded = store.compaction_expanded;
        let entity_for_toggle = entity.clone();
        let header_meta = if compaction.blocks_compacted > 0 {
            format!("已压缩 {} 块", compaction.blocks_compacted)
        } else {
            "已固定".to_owned()
        };
        let header = div()
            .id("timeline-pinned-compaction-toggle")
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                entity_for_toggle.update(cx, |store, cx| {
                    store.compaction_expanded = !store.compaction_expanded;
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Layers)
                            .with_size(Size::XSmall)
                            .text_color(t.accent),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text)
                            .child("上下文压缩摘要"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(header_meta)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child(if expanded { "收起" } else { "展开" }),
            );

        let body = if expanded {
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(compaction.summary.clone()))
                .into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(t.dim)
                .line_clamp(2)
                .text_ellipsis()
                .child(SharedString::from(compaction.summary.clone()))
                .into_any_element()
        };

        children.push(
            div()
                .id("timeline-pinned-compaction")
                .w_full()
                .rounded(px(RADIUS_CARD))
                .border_1()
                .border_color(t.border_subtle)
                .bg(t.surface_subtle)
                .px_3p5()
                .py_2p5()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(header)
                .child(body)
                .into_any_element(),
        );
    }

    Some(
        prose_rail(ty)
            .flex()
            .flex_col()
            .gap_2()
            .children(children)
            .into_any_element(),
    )
}

fn prose_rail(_ty: &settings::Typography) -> Div {
    div()
        .w_full()
        .max_w(px(MESSAGE_MAX_WIDTH_PX))
        .mx_auto()
        .px_4()
}

fn assistant_section(
    window: &mut Window,
    cx: &mut gpui_kit::App,
    kind: &BlockKind,
    source: AssistantSource,
    live: bool,
    section: usize,
    block_id: &BlockId,
    entity: &Entity<SessionStore>,
    t: &Palette,
    ty: &settings::Typography,
) -> AnyElement {
    let animate_motion = effective_motion(cx) != MotionLevel::Off;
    let reasoning = matches!(kind, BlockKind::Reasoning);
    let weak_entity = entity.downgrade();
    let (always_unfolded, expanded, header, raw_text, visible_text, md_key, md_extensions) = {
        let store = entity.read(cx);
        let raw_text = assistant_source_text(store, source);
        let visible_text = match source {
            AssistantSource::Entry(_) => raw_text.clone(),
            AssistantSource::Streaming(_) => store
                .stream_pacer
                .visible_slice(block_id, &raw_text)
                .to_owned(),
        };
        let md_key = SharedString::from(format!(
            "md-{}-{}-{section}",
            store.session_id, block_id.as_str()
        ));
        let md_extensions = store.md_extensions.clone();
        let block_model = match source {
            AssistantSource::Entry(idx) => store.entries.get(idx).and_then(|b| b.model.as_deref()),
            AssistantSource::Streaming(_) => None,
        };
        let always_unfolded = reasoning && qwen4_reasoning_unfolded(store, block_model);
        let expanded = reasoning && (always_unfolded || store.expanded_thinking.contains(block_id));
        let collapsed = reasoning && !expanded;
        let header: Option<AnyElement> = if always_unfolded {
            Some(
                if live {
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(live_dot(t.accent, true))
                        .child(shimmer_label(
                            format!("think-shimmer-{}", block_id.as_str()),
                            "梳理思路",
                            t,
                        ))
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.faint)
                        .child("思考摘要")
                        .into_any_element()
                },
            )
        } else if reasoning {
            let mut title = "思考过程".to_owned();
            if collapsed {
                let first = raw_text
                    .lines()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("");
                let preview: String = first.chars().take(48).collect();
                if !preview.is_empty() {
                    title.push_str(&format!(
                        " · {preview}{}",
                        if first.chars().count() > 48 { "…" } else { "" }
                    ));
                }
            }
            Some(
                thinking_toggle(entity, block_id, expanded, live, title, animate_motion, t)
                    .into_any_element(),
            )
        } else if matches!(kind, BlockKind::ToolCall) {
            Some(
                prose_rail(ty)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.faint)
                            .child("工具调用"),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };
        (
            always_unfolded,
            expanded,
            header,
            raw_text,
            visible_text,
            md_key,
            md_extensions,
        )
    };

    let body: Option<AnyElement> = if reasoning && !always_unfolded {
        None
    } else if reasoning {
        // 思考链路默认纯文本直出（不走 Markdown AST、表格拆分与代码高亮），显著压低长程思考期 CPU/内存开销。
        let display = if live && visible_text.is_empty() {
            &raw_text
        } else {
            &visible_text
        };
        (!display.is_empty()).then(|| {
            div()
                .ml_2p5()
                .pl_3()
                .border_l_1()
                .border_color(t.border_subtle)
                .text_size(px(10.0))
                .line_height(relative(ty.prose_line_height))
                .italic()
                .text_color(t.dim)
                .child(
                    SelectableText::new(md_key.clone(), display.to_owned())
                        .selection_color(t.selection_wash),
                )
                .into_any_element()
        })
    } else if live && visible_text.trim().is_empty() {
        None
    } else {
        Some(crate::markdown::render_document_breakout(
            window,
            cx,
            md_key.clone(),
            &visible_text,
            live,
            &md_extensions,
            weak_entity.clone(),
            t,
            ty,
        ))
    };

    let mut container = div()
        .id(("mdsec", section))
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .max_w_full()
        .children(header);

    if reasoning && !always_unfolded {
        let entity_for_body = entity.clone();
        let t_copy = *t;
        let ty_copy = *ty;
        let md_key_for_body = md_key.clone();
        let block_id_for_body = block_id.clone();
        let revealed = accordion_reveal(
            SharedString::from(format!("think-reveal-{}", block_id.as_str())),
            expanded,
            window,
            cx,
            move |cx| {
                let store = entity_for_body.read(cx);
                let raw = assistant_source_text(store, source);
                let text = match source {
                    AssistantSource::Entry(_) => raw,
                    AssistantSource::Streaming(_) => {
                        let paced = store.stream_pacer.visible_slice(&block_id_for_body, &raw);
                        if paced.is_empty() { raw } else { paced.to_owned() }
                    }
                };
                div()
                    .ml_2p5()
                    .pl_3()
                    .border_l_1()
                    .border_color(t_copy.border_subtle)
                    .text_xs()
                    .line_height(relative(ty_copy.prose_line_height))
                    .text_color(t_copy.dim)
                    .child(
                        SelectableText::new(md_key_for_body.clone(), text)
                            .selection_color(t_copy.selection_wash),
                    )
                    .into_any_element()
            },
        );
        container = container.children(revealed);
    } else if let Some(body) = body {
        container = container.child(body);
    }

    let full_text = raw_text.clone();
    let section_el = container
        .children((live && !reasoning).then(|| {
            let phrase = live_answer_phrase(&raw_text, &visible_text);
            prose_rail(ty).child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pt_0p5()
                    .child(live_dot(t.accent, true))
                    .child(shimmer_label(
                        format!("live-shimmer-{}", block_id.as_str()),
                        phrase,
                        t,
                    )),
            )
        }))
        .context_menu(move |menu, window, cx| {
            copy_context_menu(menu, window, cx, &full_text, &weak_entity)
        });

    if reasoning {
        prose_rail(ty).child(section_el).into_any_element()
    } else {
        section_el.into_any_element()
    }
}

/// 通知行:左侧呼吸点/色点 + 标签 + 正文。
fn notice_line(label: &str, text: &str, color: Hsla, t: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3p5()
        .py_2()
        .rounded(px(RADIUS_CARD))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(div().size_1p5().rounded_full().bg(color))
                .child(SharedString::from(label.to_owned())),
        )
        .child(
            div()
                .text_sm()
                .text_color(t.text)
                .child(SharedString::from(text.to_owned())),
        )
}

fn terminal_notice(
    terminal: &qaqh_protocol::SubagentTerminalView,
    text: &str,
    t: &Palette,
) -> Div {
    use qaqh_protocol::SubagentTerminalKind;
    let (label, color) = match terminal.terminal {
        SubagentTerminalKind::Completed => ("子代理已完成", t.ok),
        SubagentTerminalKind::Failed => ("子代理失败", t.bad),
        SubagentTerminalKind::Cancelled => ("子代理已取消", t.dim),
        SubagentTerminalKind::TimedOut => ("子代理超时", t.warn),
    };
    let title = format!(
        "{label} · {} (调用 {})",
        terminal.child_session_id.as_str(),
        terminal.parent_call_id.as_str()
    );
    notice_line(&title, text, color, t)
}

#[allow(clippy::too_many_arguments)]
fn timeline_entry(
    window: &mut Window,
    cx: &mut gpui_kit::App,
    entity: &Entity<SessionStore>,
    index: usize,
    t: &Palette,
    ty: &settings::Typography,
    tail_max: usize,
) -> Option<AnyElement> {
    let assistant_meta = {
        let store = entity.read(cx);
        match store.entries.get(index)? {
            BlockView {
                block_id,
                kind: block_kind @ (BlockKind::Answer | BlockKind::Reasoning),
                ..
            } => Some((block_id.clone(), *block_kind)),
            _ => None,
        }
    };
    if let Some((block_id, block_kind)) = assistant_meta {
        return Some(
            assistant_section(
                window,
                cx,
                &block_kind,
                AssistantSource::Entry(index),
                false,
                index * 2,
                &block_id,
                entity,
                t,
                ty,
            )
            .into_any_element(),
        );
    }

    let open_info = {
        let store = entity.read(cx);
        if store
            .entries
            .get(index)
            .is_some_and(|block| block.kind == BlockKind::User)
        {
            crate::handoff::detect_open_source(store, index).map(|src| {
                let text = match store.entries.get(index) {
                    Some(block) => content_text(store, &block.content),
                    _ => String::new(),
                };
                (src, text)
            })
        } else {
            None
        }
    };
    if let Some((open_source, open_text)) = open_info {
        return Some(
            crate::handoff::render_open_card(
                window,
                cx,
                entity,
                &open_text,
                &open_source,
                t,
                ty,
            )
            .into_any_element(),
        );
    }

    let seal_facts = {
        let store = entity.read(cx);
        if let Some(call_id) = store
            .entries
            .get(index)
            .filter(|block| block.kind == BlockKind::ToolCall)
            .and_then(|block| block.tool_call_id.as_ref())
        {
            store
                .tools
                .iter()
                .find(|tool| &tool.tool_call_id == call_id)
                .and_then(|tool| {
                    crate::handoff_facts::handoff_facts(tool, |content| store.content_text(content))
                })
        } else {
            None
        }
    };
    if let Some(facts) = seal_facts {
        return Some(
            crate::handoff::render_seal_card(window, cx, entity, &facts, t, ty)
                .into_any_element(),
        );
    }

    let store = entity.read(cx);
    let entry = store.entries.get(index)?;
    Some(match entry.kind {
        BlockKind::User => {
            let text = content_text(store, &entry.content);
            let actor = entry.actor.unwrap_or(BlockActor::User);
            let purpose = entry.purpose.unwrap_or(InputPurpose::TriggerTurn);
            let turn_id = entry.turn_id.as_ref();
            let images = &entry.images;
            let attachments = &entry.attachments;
            let inter_agent = entry.inter_agent.as_ref();
            let subagent_terminal = entry.subagent_terminal.as_ref();
            if let Some(terminal) = subagent_terminal {
                terminal_notice(terminal, &text, t).into_any_element()
            } else if actor == BlockActor::System && text.starts_with("<qaqh_goal_continuation") {
                notice_line("目标续跑", &text, t.warn, t).into_any_element()
            } else if let Some(envelope) = inter_agent {
                notice_line(
                    &format!("跨代理消息 · 来自 {}", envelope.author),
                    &text,
                    t.accent,
                    t,
                )
                .into_any_element()
            } else if actor != BlockActor::User {
                let label = match actor {
                    BlockActor::System => "系统插话",
                    BlockActor::Api => "API 插话",
                    BlockActor::Agent => "代理消息",
                    BlockActor::Subagent => "子代理消息",
                    BlockActor::User => unreachable!("handled above"),
                };
                notice_line(label, &text, t.dim, t).into_any_element()
            } else {
                let mut row = match purpose {
                    InputPurpose::TriggerTurn => div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_1p5()
                        .child(user_bubble(
                            SharedString::from(format!("user-msg-{index}")),
                            &text,
                            entity,
                            t,
                        )),
                    InputPurpose::QueueOnly => notice_line("排队消息", &text, t.dim, t),
                    InputPurpose::Steer => notice_line("运行中转向", &text, t.warn, t),
                    InputPurpose::Interject => notice_line("运行中插话", &text, t.warn, t),
                };
                if !images.is_empty() {
                    row = row.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(images.iter().enumerate().map(|(img_idx, image)| {
                                let weak_img = entity.downgrade();
                                let lightbox_ref = image.clone();
                                div()
                                    .id(SharedString::from(format!("user-img-{index}-{img_idx}")))
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_img.update(cx, |store, cx| {
                                            store
                                                .attachment_state
                                                .open_lightbox(lightbox_ref.clone());
                                            cx.notify();
                                        });
                                    })
                                    .child(qaqh_gpui_render::media::preview(
                                        image,
                                        store.blobs.get(&image.hash),
                                    ))
                            })),
                    );
                }
                if !attachments.is_empty() {
                    row = row.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1p5()
                            .children(attachments.iter().map(|reference| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(t.surface_subtle)
                                    .border_1()
                                    .border_color(t.border_subtle)
                                    .child(
                                        Icon::new(IconName::FileText)
                                            .with_size(Size::XSmall)
                                            .text_color(t.dim),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(t.dim)
                                            .child(SharedString::from(
                                                crate::attachments::file_chip_label(
                                                    store, reference,
                                                ),
                                            )),
                                    )
                            })),
                    );
                }
                if matches!(purpose, InputPurpose::TriggerTurn)
                    && !store.is_running()
                    && let Some(tid) = turn_id
                {
                    let tid_str = tid.as_str().to_owned();
                    let confirming =
                        store.confirm_truncate_turn.as_deref() == Some(tid_str.as_str());
                    let group_id = SharedString::from(format!("user-turn-{tid_str}"));
                    let weak_undo = entity.downgrade();
                    let text_owned = text.clone();
                    let bar = if confirming {
                        let tid_confirm = tid_str.clone();
                        let weak_confirm = weak_undo.clone();
                        let weak_cancel = weak_undo;
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id(SharedString::from(format!("turn-trunc-ok-{tid_str}")))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(soft(t.bad, 0.12))
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.bad)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(soft(t.bad, 0.20)))
                                    .on_click(move |_, window, cx| {
                                        let tid = tid_confirm.clone();
                                        let prefill = text_owned.clone();
                                        let _ = weak_confirm.update(cx, |store, cx| {
                                            if let Ok(turn_id) = TurnId::new(tid) {
                                                store.truncate_turn(
                                                    turn_id,
                                                    Some(prefill),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    })
                                    .child("确认从此处截断？"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("turn-trunc-no-{tid_str}")))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(RADIUS_CHIP))
                                    .text_xs()
                                    .text_color(t.dim)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.hover).text_color(t.text))
                                    .on_click(move |_, _, cx| {
                                        let _ = weak_cancel.update(cx, |store, cx| {
                                            store.confirm_truncate_turn = None;
                                            cx.notify();
                                        });
                                    })
                                    .child("取消"),
                            )
                    } else {
                        let tid_arm = tid_str.clone();
                        div()
                            .flex()
                            .items_center()
                            .opacity(0.0)
                            .group_hover(group_id.clone(), |s| s.opacity(1.0))
                            .child(
                                div()
                                    .id(SharedString::from(format!("turn-trunc-arm-{tid_str}")))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(RADIUS_CHIP))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(t.faint)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.hover).text_color(t.text))
                                    .on_click(move |_, _, cx| {
                                        let tid = tid_arm.clone();
                                        let _ = weak_undo.update(cx, |store, cx| {
                                            store.confirm_truncate_turn = Some(tid);
                                            cx.notify();
                                        });
                                    })
                                    .child(Icon::new(IconName::Undo2).with_size(Size::XSmall))
                                    .child("撤回并重编辑"),
                            )
                    };
                    div()
                        .id(SharedString::from(format!("user-turn-wrap-{}", tid.as_str())))
                        .group(group_id)
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_1()
                        .child(row)
                        .child(bar)
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            }
        }
        BlockKind::Answer | BlockKind::Reasoning => unreachable!("handled above"),
        BlockKind::ToolCall => {
            let call_id = entry.tool_call_id.as_ref()?;
            let tool = store.tools.iter().find(|tool| &tool.tool_call_id == call_id)?;
            tool_card(cx, store, entity, tool, t, tail_max).into_any_element()
        }
        BlockKind::System => div()
            .flex()
            .items_center()
            .gap_3()
            .py_1()
            .child(div().flex_1().h(px(1.)).bg(t.border_subtle))
            .child(div().text_xs().text_color(t.faint).child(SharedString::from(
                content_text(store, &entry.content),
            )))
            .child(div().flex_1().h(px(1.)).bg(t.border_subtle))
            .into_any_element(),
        BlockKind::ToolResult => return None,
    })
}

fn interaction_card(
    kind_label: &str,
    request: &str,
    buttons: Vec<AnyElement>,
    body: Vec<AnyElement>,
    t: &Palette,
) -> Div {
    div()
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(soft(t.warn, 0.35))
        .bg(t.warn_bg)
        .shadow(shadow_card(t))
        .px_3p5()
        .py_2p5()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .with_size(Size::XSmall)
                        .text_color(t.warn),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.warn)
                        .child(SharedString::from(format!("需要确认 · {kind_label}"))),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(t.text)
                .child(SharedString::from(request.to_string())),
        )
        .when(!body.is_empty(), |card| {
            card.child(div().flex().flex_col().gap_1().children(body))
        })
        .when(!buttons.is_empty(), |card| {
            card.child(div().flex().gap_2().children(buttons))
        })
}

fn turn_outcome_card(
    cx: &gpui_kit::App,
    entity: &Entity<SessionStore>,
    turn_id: &TurnId,
    t: &Palette,
) -> AnyElement {
    let terminal = visible_terminal_for_turn(&entity.read(cx).turns, turn_id).cloned();
    let Some(terminal) = terminal else {
        return div().into_any_element();
    };
    match terminal {
        TurnTerminal::Failed { code, message } => {
            let copy_payload = if message.trim().is_empty() {
                code.clone()
            } else {
                format!("{code}: {message}")
            };
            div()
                .rounded(px(RADIUS_CARD))
                .border_1()
                .border_color(soft(t.bad, 0.30))
                .bg(soft(t.bad, 0.08))
                .shadow(shadow_card(t))
                .px_3p5()
                .py_2p5()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_w_0()
                                .child(
                                    Icon::new(IconName::CircleAlert)
                                        .with_size(Size::XSmall)
                                        .text_color(t.bad),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.bad)
                                        .child("本轮执行失败"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(t.dim)
                                        .child(SharedString::from(code)),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "copy-turn-error-{}",
                                    turn_id.as_str()
                                )))
                                .p_1()
                                .rounded(px(RADIUS_CHIP))
                                .cursor_pointer()
                                .text_color(t.dim)
                                .hover(|style| style.bg(t.hover).text_color(t.text))
                                .child(Icon::new(IconName::Copy).with_size(Size::XSmall))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                        copy_payload.clone(),
                                    ));
                                }),
                        ),
                )
                .when(!message.trim().is_empty(), |card| {
                    card.child(
                        div()
                            .text_sm()
                            .text_color(t.text)
                            .child(SharedString::from(message)),
                    )
                })
                .into_any_element()
        }
        TurnTerminal::Interrupted { code } => div()
            .rounded(px(RADIUS_CARD))
            .border_1()
            .border_color(soft(t.warn, 0.30))
            .bg(t.warn_bg)
            .px_3p5()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .with_size(Size::XSmall)
                    .text_color(t.warn),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.warn)
                    .child("本轮执行已中断"),
            )
            .child(div().text_xs().text_color(t.dim).child(SharedString::from(code)))
            .into_any_element(),
        TurnTerminal::Cancelled { code } => div()
            .rounded(px(RADIUS_CARD))
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.surface_subtle)
            .px_3p5()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::CircleX)
                    .with_size(Size::XSmall)
                    .text_color(t.dim),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(t.dim)
                    .child("本轮已取消"),
            )
            .child(div().text_xs().text_color(t.faint).child(SharedString::from(code)))
            .into_any_element(),
        TurnTerminal::Completed => div().into_any_element(),
    }
}

impl Render for SessionStore {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *cx.colors();
        crate::terminal_panel::sync(self, cx);

        let settings = settings::get(cx).clone();
        let ty = settings.typography();
        let tail_max = settings.behavior.output_tail_max;
        let collapse_work_trace = settings.behavior.collapse_work_trace;
        self.output_budget = tail_max;

        let (display_items, live_tail_attached, live_tail_key, live_tail_turn_id, rebuilt) =
            crate::timeline_cache::resolve(self, collapse_work_trace);
        if collapse_work_trace && rebuilt {
            let mut active_live: Vec<(String, Option<TurnId>)> = display_items
                .iter()
                .filter_map(|item| match item {
                    TimelineItem::WorkTrace { trace_key, turn_id, attach_live_tail: true, .. } => {
                        Some((trace_key.clone(), turn_id.clone()))
                    }
                    _ => None,
                })
                .collect();
            if !live_tail_attached && has_live_foldable_tail(self) {
                active_live.push((live_tail_key.clone(), live_tail_turn_id));
            }
            let finished_keys: Vec<String> = self
                .trace_started_at
                .keys()
                .filter(|k| !active_live.iter().any(|(ak, _)| ak == *k))
                .cloned()
                .collect();
            for k in finished_keys {
                if let Some(started) = self.trace_started_at.remove(&k) {
                    self.trace_elapsed_ms
                        .insert(k, started.elapsed().as_millis() as u64);
                }
            }
            for (key, turn_id) in &active_live {
                self.trace_started_at.entry(key.clone()).or_insert_with(|| {
                    turn_id
                        .as_ref()
                        .and_then(|tid| self.turn_started_at.get(tid).copied())
                        .filter(|_| self.trace_elapsed_ms.is_empty())
                        .unwrap_or_else(Instant::now)
                });
                let handle = self
                    .trace_scroll_handles
                    .entry(key.clone())
                    .or_insert_with(ScrollHandle::new);
                if !self.collapsed_traces.contains(key) {
                    let max_y = handle.max_offset().y;
                    let off_y = handle.offset().y;
                    if max_y <= px(0.0) || off_y <= -max_y + px(28.0) {
                        handle.scroll_to_bottom();
                    }
                }
            }
            for item in display_items.iter() {
                if let TimelineItem::WorkTrace { trace_key, .. } = item {
                    self.trace_scroll_handles
                        .entry(trace_key.clone())
                        .or_insert_with(ScrollHandle::new);
                }
            }
        }
        crate::a2ui::host::sync_surfaces(self, window, cx);

        let list_state = self.timeline_list.clone();
        let target_count = display_items.len() + 1;
        let current_count = list_state.item_count();
        if current_count != target_count {
            let old_history = current_count.saturating_sub(1);
            let new_history = display_items.len();
            let start = old_history.min(new_history);
            list_state.splice(start..old_history, new_history - start);
        }

        let follow = settings.behavior.stream_follow;
        if self.timeline_follow_setting != Some(follow) {
            list_state.set_follow_mode(if follow {
                FollowMode::Tail
            } else {
                FollowMode::Normal
            });
            self.timeline_follow_setting = Some(follow);
        }

        // 仅在非运行态挂载底部「复制此条回复」图标按钮，避免执行中途在过程旁白下误显。
        let last_assistant = (!self.is_running()).then(|| {
            display_items.iter().rev().find_map(|item| match item {
                TimelineItem::Single(idx)
                    if self.entries.get(*idx).is_some_and(|block| {
                        matches!(block.kind, BlockKind::Answer | BlockKind::Reasoning)
                    }) =>
                {
                    Some(*idx)
                }
                _ => None,
            })
        }).flatten();
        let latest_user_item_idx = display_items.iter().rposition(|item| match item {
            TimelineItem::Single(idx) => self.entries.get(*idx).is_some_and(is_user_turn_trigger),
            _ => false,
        });
        let todos_all_done = crate::inline_todo::all_completed(&self.todos);
        let unattached_live_trace = collapse_work_trace
            && !live_tail_attached
            && has_live_foldable_tail(self);
        let completed_todo_trace_key: Option<String> = todos_all_done
            .then(|| {
                if unattached_live_trace {
                    return Some(live_tail_key.clone());
                }
                let start = latest_user_item_idx.unwrap_or(0);
                display_items
                    .get(start..)
                    .into_iter()
                    .flatten()
                    .rev()
                    .find_map(|item| match item {
                        TimelineItem::WorkTrace { trace_key, .. } => Some(trace_key.clone()),
                        _ => None,
                    })
            })
            .flatten();
        let entity = cx.entity();
        let items_for_list = display_items.clone();
        let completed_key_for_list = completed_todo_trace_key.clone();
        let timeline_list_el = list(list_state, move |index, window, cx| {
            let row = div().w_full().when(index == 0, |row| row.pt_4());
            let gap = px((10.0 + ty.density_shift).max(4.));
            let top_banner = (index == 0)
                .then(|| timeline_top_banners(entity.read(cx), &entity, &t, &ty))
                .flatten();

            if let Some(item) = items_for_list.get(index) {
                let item_el = match item {
                    TimelineItem::Single(entry_idx) => {
                        let is_assistant = entity.read(cx).entries.get(*entry_idx).is_some_and(
                            |block| matches!(block.kind, BlockKind::Answer | BlockKind::Reasoning),
                        );
                        match timeline_entry(window, cx, &entity, *entry_idx, &t, &ty, tail_max) {
                            Some(content) => {
                                let wrapped = if is_assistant {
                                    content
                                } else {
                                    prose_rail(&ty).child(content).into_any_element()
                                };
                                let mut row = row.pb(gap).child(wrapped);
                                if latest_user_item_idx == Some(index) {
                                    let store = entity.read(cx);
                                    if crate::inline_todo::should_show_inline_card(&store.todos) {
                                        let todos = store.todos.clone();
                                        let collapsed = store.inline_todo.collapsed;
                                        row = row.child(
                                            prose_rail(&ty).pt(gap).child(
                                                crate::inline_todo::render_inline_card(
                                                    &entity, &todos, collapsed, &t, cx,
                                                ),
                                            ),
                                        );
                                    } else if todos_all_done && completed_key_for_list.is_none() {
                                        let todos = store.todos.clone();
                                        row = row.child(
                                            prose_rail(&ty).pt_1p5().child(
                                                crate::inline_todo::completed_badge(
                                                    "inline-todo-done-fallback".into(),
                                                    todos,
                                                    &t,
                                                    cx,
                                                ),
                                            ),
                                        );
                                    }
                                }
                                if last_assistant == Some(*entry_idx) {
                                    row = row.child(
                                        prose_rail(&ty).child(copy_last_reply_button(
                                            &entity, *entry_idx, &t,
                                        )),
                                    );
                                }
                                row.into_any_element()
                            }
                            None => row.into_any_element(),
                        }
                    }
                    TimelineItem::ToolBurst { group_id, indices } => row
                        .pb(gap)
                        .child(prose_rail(&ty).child(tool_burst_card(
                            window, cx, &entity, *group_id, indices, &t, tail_max,
                        )))
                        .into_any_element(),
                    TimelineItem::WorkTrace {
                        trace_key,
                        indices,
                        attach_live_tail,
                        ..
                    } => {
                        let done_todos = (completed_key_for_list.as_deref() == Some(trace_key.as_str()))
                            .then(|| entity.read(cx).todos.clone());
                        row.pb(gap)
                            .child(prose_rail(&ty).child(work_trace_card(
                                window,
                                cx,
                                &entity,
                                trace_key.clone(),
                                indices,
                                *attach_live_tail,
                                done_todos,
                                &t,
                                &ty,
                                tail_max,
                            )))
                            .into_any_element()
                    }
                    TimelineItem::TurnOutcome(turn_id) => row
                        .pb(gap)
                        .child(prose_rail(&ty).child(turn_outcome_card(cx, &entity, turn_id, &t)))
                        .into_any_element(),
                    TimelineItem::Surface(surface_id) => match crate::a2ui::host::render_surface_item(cx, &entity, surface_id, &t) {
                        Some(el) => row.pb(gap).child(prose_rail(&ty).child(el)).into_any_element(),
                        None => row.into_any_element(),
                    },
                    TimelineItem::Optimistic(text) => row.pb(gap).child(prose_rail(&ty).child(user_bubble(SharedString::from(format!("optimistic-msg-{index}")), text, &entity, &t))).into_any_element(),
                };
                return match top_banner {
                    Some(banner) => div()
                        .w_full()
                        .pt_4()
                        .flex()
                        .flex_col()
                        .gap(gap)
                        .child(banner)
                        .child(item_el)
                        .into_any_element(),
                    None => item_el,
                };
            }

            let (streaming_meta, show_unattached_live_trace) = {
                let store = entity.read(cx);
                let unfold_live = store.uncollapsed_reasoning_active();
                let streaming_meta: Vec<(usize, BlockId, BlockKind)> = store
                    .streaming
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, kind, text))| {
                        has_assistant_text(*kind, text)
                            && (!collapse_work_trace
                                || *kind == BlockKind::Answer
                                || (*kind == BlockKind::Reasoning && unfold_live))
                    })
                    .map(|(i, (block_id, kind, _))| (i, block_id.clone(), *kind))
                    .collect();
                let show_live_trace = collapse_work_trace
                    && !live_tail_attached
                    && has_live_foldable_tail(store);
                (streaming_meta, show_live_trace)
            };

            let live_trace_el = show_unattached_live_trace.then(|| {
                let done_todos = (completed_key_for_list.as_deref() == Some(live_tail_key.as_str()))
                    .then(|| entity.read(cx).todos.clone());
                prose_rail(&ty)
                    .child(work_trace_card(
                        window,
                        cx,
                        &entity,
                        live_tail_key.clone(),
                        &[],
                        true,
                        done_todos,
                        &t,
                        &ty,
                        tail_max,
                    ))
                    .into_any_element()
            });
            let live_inline_todo_el = latest_user_item_idx.is_none().then(|| {
                let store = entity.read(cx);
                if crate::inline_todo::should_show_inline_card(&store.todos) {
                    let todos = store.todos.clone();
                    let collapsed = store.inline_todo.collapsed;
                    Some(
                        prose_rail(&ty)
                            .child(crate::inline_todo::render_inline_card(
                                &entity, &todos, collapsed, &t, cx,
                            ))
                            .into_any_element(),
                    )
                } else if todos_all_done && completed_key_for_list.is_none() {
                    let todos = store.todos.clone();
                    Some(
                        prose_rail(&ty)
                            .child(crate::inline_todo::completed_badge(
                                "inline-todo-done-live-fallback".into(),
                                todos,
                                &t,
                                cx,
                            ))
                            .into_any_element(),
                    )
                } else {
                    None
                }
            }).flatten();

            let streaming_els: Vec<AnyElement> = streaming_meta
                .into_iter()
                .map(|(i, block_id, kind)| {
                    assistant_section(
                        window,
                        cx,
                        &kind,
                        AssistantSource::Streaming(i),
                        true,
                        i * 2 + 1,
                        &block_id,
                        &entity,
                        &t,
                        &ty,
                    )
                    .into_any_element()
                })
                .collect();

            let animate_motion = effective_motion(cx) != MotionLevel::Off;
            let store = entity.read(cx);
            let referenced_tools: HashSet<_> = store
                .entries
                .iter()
                .filter_map(|block| block.tool_call_id.as_ref())
                .collect();

            let arg_stream_els: Vec<AnyElement> = if collapse_work_trace {
                Vec::new()
            } else {
                store
                    .arg_stream
                    .iter()
                    .map(|stream| {
                        prose_rail(&ty)
                            .child(render_arg_stream_item(
                                store,
                                &entity,
                                stream,
                                animate_motion,
                                &t,
                            ))
                            .into_any_element()
                    })
                    .collect()
            };

            let unref_tool_els: Vec<AnyElement> = store
                .tools
                .iter()
                .filter_map(|tool| {
                    if !is_live_unreferenced_tool(&referenced_tools, tool) {
                        return None;
                    }
                    if collapse_work_trace && is_trace_foldable_tool_view(store, tool) {
                        return None;
                    }
                    Some(
                        prose_rail(&ty)
                            .child(tool_card(cx, store, &entity, tool, &t, tail_max))
                            .into_any_element(),
                    )
                })
                .collect();

            let live_idle_el = (store.is_running()
                && !live_tail_attached
                && live_trace_el.is_none()
                && streaming_els.is_empty()
                && arg_stream_els.is_empty()
                && unref_tool_els.is_empty()
                && store.interactions.is_empty())
            .then(|| {
                let phrase = live_work_phrase(store);
                prose_rail(&ty)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .py_1()
                            .child(live_dot(t.accent, true))
                            .child(shimmer_label("live-idle-shimmer", phrase, &t)),
                    )
                    .into_any_element()
            });

            div()
                .w_full()
                .when(index == 0, |row| row.pt_4())
                .pb_6()
                .flex()
                .flex_col()
                .gap(gap)
                .children(top_banner)
                .children(live_inline_todo_el)
                .children(live_trace_el)
                .children(streaming_els)
                .children(arg_stream_els)
                .children(unref_tool_els)
                .children(live_idle_el)
                .children(store.subagents.iter().map(|subagent| {
                    let status = format!("{:?}", subagent.status);
                    let row = div()
                        .px_3()
                        .py_2()
                        .rounded(px(RADIUS_CONTROL))
                        .bg(t.surface_subtle)
                        .border_1()
                        .border_color(t.border_subtle)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(t.dim)
                        .child(Icon::new(IconName::Bot).with_size(Size::XSmall).text_color(t.accent))
                        .child(SharedString::from(format!(
                            "子代理 {} · {status} · {}",
                            subagent.session_id.as_str(),
                            subagent
                                .nickname
                                .as_deref()
                                .unwrap_or("未命名"),
                        )));
                    prose_rail(&ty).child(row).into_any_element()
                }))
                .into_any_element()
        })
        .flex_1()
        .min_h_0()
        .w_full();

        let timeline_body = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(timeline_list_el)
            .child(
                bottom_fade_mask(t.stage, 20.)
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0(),
            )
            .child(self.rail.clone())
            .child(self.overlay.clone());

        let timeline = div()
            .id("timeline-panel")
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|store, event: &MouseMoveEvent, _, cx| {
                let rail = store.rail.clone();
                let bounds = store.timeline_list.viewport_bounds();
                if f32::from(bounds.size.width) <= 0.0 {
                    return;
                }
                let rel_x = f32::from(event.position.x - bounds.origin.x);
                let near_now = rail.read(cx).is_near_left();
                let threshold = if near_now { 104.0 } else { 72.0 };
                let near = rel_x >= 0.0 && rel_x <= threshold;
                rail.update(cx, |rail, cx| rail.set_near_left(near, cx));
            }))
            .on_hover(cx.listener(|store, hovered: &bool, _, cx| {
                if !*hovered {
                    let rail = store.rail.clone();
                    rail.update(cx, |rail, cx| rail.set_near_left(false, cx));
                }
            }))
            .child(timeline_body)
            .vertical_scrollbar(&self.timeline_list);

        let mut pending_interactions = Vec::new();
        for interaction in self.interactions.clone().iter() {
            match interaction.kind {
                InteractionKind::Permission => {
                    // V3 按钮组由后端直供(`choices`),前端不许自己猜。
                    let interaction_id = interaction.interaction_id.clone();
                    let uid = interaction.interaction_id.as_str().to_owned();
                    let mut buttons: Vec<AnyElement> = Vec::new();
                    for (choice_index, choice) in interaction.choices.iter().enumerate() {
                        let resolution = match choice.decision {
                            PermissionDecisionKind::Approved => {
                                Some(CommandInteractionResolution::Approve {
                                    scope: PermissionGrantScope::Once,
                                })
                            }
                            PermissionDecisionKind::ApprovedForSession => {
                                Some(CommandInteractionResolution::Approve {
                                    scope: PermissionGrantScope::Session,
                                })
                            }
                            PermissionDecisionKind::Rejected => {
                                Some(CommandInteractionResolution::Reject {
                                    text: String::new(),
                                })
                            }
                            PermissionDecisionKind::Answered
                            | PermissionDecisionKind::Dismissed => None,
                        };
                        let Some(resolution) = resolution else { continue };
                        let color = match choice.tone {
                            ChoiceTone::Primary => t.accent,
                            ChoiceTone::Secondary => t.ok,
                            ChoiceTone::Destructive => t.bad,
                        };
                        let target = interaction_id.clone();
                        let listener = cx.listener(
                            move |store: &mut SessionStore, _, _, cx: &mut Context<SessionStore>| {
                                store.respond_interaction(&target, resolution.clone());
                                cx.notify();
                            },
                        );
                        buttons.push(
                            action_button(
                                cx,
                                format!("{uid}-choice-{choice_index}"),
                                choice.label.clone(),
                                color,
                                listener,
                                &t,
                            )
                            .into_any_element(),
                        );
                    }
                    let mut body: Vec<AnyElement> = Vec::new();
                    if let Some(permission) = &interaction.permission {
                        let mut meta = vec![permission.category.clone(), permission.risk.clone()];
                        if let Some(summary) = &permission.action_summary {
                            meta.push(summary.clone());
                        }
                        body.push(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .child(SharedString::from(meta.join(" · ")))
                                .into_any_element(),
                        );
                        if !permission.paths.is_empty() {
                            body.push(
                                div()
                                    .text_xs()
                                    .text_color(t.faint)
                                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                    .child(SharedString::from(permission.paths.join("\n")))
                                    .into_any_element(),
                            );
                        }
                    }
                    pending_interactions.push(
                        interaction_card(
                            &interaction.title,
                            &interaction.body,
                            buttons,
                            body,
                            &t,
                        )
                        .into_any_element(),
                    );
                }
                InteractionKind::Ask => {
                    pending_interactions.push(crate::ask_dock::render(
                        self,
                        interaction,
                        window,
                        cx,
                        &t,
                    ));
                }
            }
        }

        let interactions_box = (!pending_interactions.is_empty()).then(|| {
            div()
                .w_full()
                .max_w(px(MESSAGE_MAX_WIDTH_PX))
                .mx_auto()
                .px_4()
                .pb_2()
                .flex()
                .flex_col()
                .gap_2()
                .children(pending_interactions)
        });

        let bottom_dock = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .children(provider_retry_banner(self, &t))
            .children(crate::code_panel::review_button(self, &t, cx))
            .children(interactions_box)
            .child(self.dock.clone());

        let conversation = qaqh_gpui_kit::kit::stage_surface(&t)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(crate::controls::search(self, cx))
            .child(timeline)
            .child(bottom_dock);

        div()
            .id("session-stage-row")
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .on_drag_move::<crate::overview_panel::OverviewDrag>(cx.listener(
                |store, event: &DragMoveEvent<crate::overview_panel::OverviewDrag>, _, cx| {
                    store.update_overview_drag(event.event.position.x, cx);
                },
            ))
            .on_drop::<crate::overview_panel::OverviewDrag>(cx.listener(|store, _, _, cx| {
                store.finish_overview_drag(cx);
            }))
            .on_drop::<gpui_kit::ExternalPaths>(cx.listener(
                |store, paths: &gpui_kit::ExternalPaths, window, cx| {
                    crate::attachments::handle_external_paths(store, &paths.0, window, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|store, _, _, cx| {
                    store.finish_overview_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|store, _, _, cx| {
                    store.finish_overview_drag(cx);
                }),
            )
            .child(self.overview_stage_probe())
            .child(conversation)
            .children(crate::overview_panel::render(self, &t, &ty, window, cx))
            .children(crate::terminal_panel::render(self, &t, &ty, window, cx))
            .children(crate::composer::model_params_modal(self, cx, &t))
            .children(crate::attachments::image_lightbox(self, cx, &t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::TurnSummary;

    #[test]
    fn visible_terminal_filters_completed_and_appends_orphans() {
        let t_ok = TurnId::new("t1").expect("t1");
        let t_fail = TurnId::new("t2").expect("t2");
        let t_orphan = TurnId::new("t3").expect("t3");
        let turns = vec![
            TurnSummary {
                turn_id: t_ok.clone(),
                input_id: None,
                ordinal: 1,
                phase: None,
                terminal: Some(TurnTerminal::Completed),
                usage: None,
                started_at_ms: 1,
            },
            TurnSummary {
                turn_id: t_fail.clone(),
                input_id: None,
                ordinal: 2,
                phase: None,
                terminal: Some(TurnTerminal::Failed {
                    code: "provider_failed".into(),
                    message: "HTTP 404".into(),
                }),
                usage: None,
                started_at_ms: 2,
            },
            TurnSummary {
                turn_id: t_orphan.clone(),
                input_id: None,
                ordinal: 3,
                phase: None,
                terminal: Some(TurnTerminal::Interrupted {
                    code: "crash".into(),
                }),
                usage: None,
                started_at_ms: 3,
            },
        ];

        assert!(visible_terminal_for_turn(&turns, &t_ok).is_none());
        assert!(matches!(
            visible_terminal_for_turn(&turns, &t_fail),
            Some(TurnTerminal::Failed { code, .. }) if code == "provider_failed"
        ));

        let mut items = Vec::new();
        let mut emitted = HashSet::new();
        emitted.insert(t_fail);
        append_orphan_turn_outcomes(&mut items, &turns, &emitted);
        assert_eq!(items.len(), 1);
        assert!(matches!(&items[0], TimelineItem::TurnOutcome(id) if id == &t_orphan));
    }
}

#[cfg(test)]
mod unref_tool_tests {
    use super::*;

    fn sample_tool(id: &str, status: ToolCallStatus) -> ToolCallView {
        ToolCallView {
            tool_call_id: ToolCallId::new(id).expect("valid tool call id"),
            turn_id: None,
            tool_name: "exec_command".to_string(),
            description: None,
            status,
            started_at_ms: 1,
            finished_at_ms: None,
            args: None,
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: Vec::new(),
            view: None,
            failure: None,
        }
    }

    #[test]
    fn live_unreferenced_tool_rejects_terminal_history_outside_tail_window() {
        let referenced_id = ToolCallId::new("call-in-window").expect("id");
        let mut referenced = HashSet::new();
        referenced.insert(&referenced_id);

        for terminal in [
            ToolCallStatus::Succeeded,
            ToolCallStatus::Failed,
            ToolCallStatus::Cancelled,
            ToolCallStatus::Indeterminate,
        ] {
            let historical = sample_tool("call-older-than-tail", terminal);
            assert!(
                !is_live_unreferenced_tool(&referenced, &historical),
                "已终态窗外工具 {terminal:?} 不得误挂到尾部实时流"
            );
        }

        for live in [
            ToolCallStatus::Pending,
            ToolCallStatus::AwaitingInteraction,
            ToolCallStatus::Running,
            ToolCallStatus::Cancelling,
        ] {
            let active = sample_tool("call-live", live);
            assert!(
                is_live_unreferenced_tool(&referenced, &active),
                "未落块的活跃工具 {live:?} 应允许进入尾部兜底"
            );
        }

        let in_window_running = sample_tool("call-in-window", ToolCallStatus::Running);
        assert!(
            !is_live_unreferenced_tool(&referenced, &in_window_running),
            "已在 entries 中引用的工具不得重复进入尾部兜底"
        );
    }

    #[test]
    fn extract_streaming_description_reads_partial_and_complete_json() {
        assert_eq!(extract_streaming_description("{\"description\":\"正在读"), None);
        assert_eq!(
            extract_streaming_description(
                "{\"description\":\"读取配置文件\",\"cmd\":\"cat Cargo.toml"
            ),
            Some("读取配置文件".to_string())
        );
        assert_eq!(
            extract_streaming_description("{\"cmd\":\"ls\",\"description\":\"列出目录\"}"),
            Some("列出目录".to_string())
        );
        assert_eq!(extract_streaming_description("{\"description\":\"   \"}"), None);
    }

    #[test]
    fn summarize_work_trace_surfaces_tool_description_when_collapsed() {
        let mut call = sample_tool("call-with-desc", ToolCallStatus::Succeeded);
        assert_eq!(tool_description(&call), None);
        call.description = Some("  检查工作区配置  ".to_string());
        assert_eq!(tool_description(&call), Some("检查工作区配置"));

        let parts = vec!["查阅 ×1".to_string()];
        let settled = crate::activity_phrase::format_work_trace_summary(
            tool_description(&call).map(str::to_string),
            &parts,
            1,
            false,
        );
        assert_eq!(settled, "检查工作区配置 · 查阅 ×1");

        let live_desc = extract_streaming_description(
            "{\"description\":\"批量扫描模块\",\"code\":\"await tools.",
        );
        let live = crate::activity_phrase::format_work_trace_summary(live_desc, &parts, 1, true);
        assert_eq!(live, "批量扫描模块 · 查阅 ×1");
    }

    // gpui_platform_macos::headless() requires the main thread and CFRunLoopRun does not exit on cx.quit().
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn build_timeline_keeps_all_answers_in_order_and_folds_todos_with_tools() {
        use gpui_kit::{AppContext as _, WindowOptions};
        use qaqh_protocol::{BlockView, ContentRef, SessionId};

        let passed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let passed_flag = passed.clone();

        gpui_kit::platform::headless().run(move |cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);

            let (tx, _rx) = futures::channel::mpsc::unbounded();
            let seed = SessionId::new("ses_timeline_ux_invariants").expect("valid session id");
            let flag = passed_flag.clone();
            let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| {
                    let mut store = SessionStore::new(
                        seed,
                        tx,
                        crate::persist::Draft::default(),
                        crate::blob_cache::SharedBlobCache::default(),
                        window,
                        cx,
                    );
                    let turn = TurnId::new("turn-1").expect("turn id");
                    let c_todo = ToolCallId::new("call-todo").expect("call id");
                    let c_ptc = ToolCallId::new("call-ptc").expect("call id");

                    let mut todo_tool = sample_tool("call-todo", ToolCallStatus::Succeeded);
                    todo_tool.tool_name = "todo_write".to_string();
                    let mut ptc_tool = sample_tool("call-ptc", ToolCallStatus::Succeeded);
                    ptc_tool.tool_name = "run_code".to_string();
                    store.tools = vec![todo_tool, ptc_tool];

                    let mk_block = |id: &str, ord: u64, kind: BlockKind, text: &str, call: Option<ToolCallId>| BlockView {
                        block_id: BlockId::new(id).expect("bid"),
                        ord,
                        turn_id: Some(turn.clone()),
                        kind,
                        actor: (kind == BlockKind::User).then_some(BlockActor::User),
                        purpose: (kind == BlockKind::User).then_some(InputPurpose::TriggerTurn),
                        content: ContentRef::Inline { text: text.to_string() },
                        tool_call_id: call,
                        images: Vec::new(),
                        attachments: Vec::new(),
                        model: None,
                        generated_ms: None,
                        created_at_ms: 0,
                        usage: None,
                        inter_agent: None,
                        subagent_terminal: None,
                    };

                    // User -> Answer(中途发言) -> TodoCall + PtcCall -> Answer(最终答复)
                    store.entries = vec![
                        mk_block("b0", 0, BlockKind::User, "开始改造", None),
                        mk_block("b1", 1, BlockKind::Answer, "先检查仓库再动手。", None),
                        mk_block("b2", 2, BlockKind::ToolCall, "", Some(c_todo)),
                        mk_block("b3", 3, BlockKind::ToolCall, "", Some(c_ptc)),
                        mk_block("b4", 4, BlockKind::Answer, "已全部完成。", None),
                    ];

                    let proj = build_timeline_items(&store, true);
                    assert_eq!(proj.items.len(), 4, "应为 User + 中途 Answer + WorkTrace(todo+ptc) + 最终 Answer");
                    assert!(matches!(proj.items[0], TimelineItem::Single(0)));
                    assert!(matches!(proj.items[1], TimelineItem::Single(1)), "中途 Answer 不得被撤回进 WorkTrace");
                    assert!(
                        matches!(&proj.items[2], TimelineItem::WorkTrace { indices, .. } if indices == &[2, 3]),
                        "todo_write 与 run_code 应顺序归入同一 WorkTrace 而不拆出内联大白卡"
                    );
                    assert!(matches!(proj.items[3], TimelineItem::Single(4)), "最终 Answer 必须直接可见");
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    store
                })
            });
            cx.spawn(async move |cx| {
                let _ = open_task.await.expect("headless open_window");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });

        assert!(passed.load(std::sync::atomic::Ordering::SeqCst));
    }
}
