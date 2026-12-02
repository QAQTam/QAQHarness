//! `SessionStore` 跟底滑窗与关联集合裁剪策略(独立子模块,`store.rs` / `reducer.rs`
//! 只做薄调用)。常量冻结见下;策略纯函数化以便无界面单测直接覆盖。

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use gpui_kit::ScrollHandle;
use qaqh_protocol::{
    BlockId, BlockView, ExecSessionSnapshot, ToolCallId, ToolCallView, TurnId, TurnSummary,
};

use crate::store::{ArgStream, SessionStore};

#[cfg(test)]
mod tests;

/// 跟底态触发裁头部的水位。
pub(crate) const ENTRIES_HIGH_WATER: usize = 700;
/// 裁头部后保留的目标窗口。
pub(crate) const ENTRIES_TARGET: usize = 500;
/// 回合摘要保留上限。
pub(crate) const MAX_TURNS: usize = 80;
/// 不被存活块引用时额外保留的最近工具数。
pub(crate) const MAX_TOOLS_EXTRA: usize = 200;
/// 终态执行会话保留上限。
pub(crate) const MAX_FINISHED_EXEC_SESSIONS: usize = 50;
/// 终态执行会话尾窗预览字节帽(完整日志仍由后端区间读提供)。
pub(crate) const FINISHED_EXEC_PREVIEW_MAX_BYTES: usize = 2048;
/// 非活跃会话压缩后的块数。
pub(crate) const COMPACT_INACTIVE_ENTRIES: usize = 100;

/// 滑窗策略作用的集合视图(纯数据,零 `Context`/零 `Window`)。
pub(crate) struct BudgetView<'a> {
    pub entries: &'a mut Vec<BlockView>,
    pub turns: &'a mut Vec<TurnSummary>,
    pub tools: &'a mut Vec<ToolCallView>,
    pub expanded_tools: &'a mut HashSet<ToolCallId>,
    pub expanded_thinking: &'a mut HashSet<BlockId>,
    pub toggled_todo_cards: &'a mut HashSet<ToolCallId>,
    pub turn_started_at: &'a mut HashMap<TurnId, Instant>,
    pub turn_elapsed_ms: &'a mut HashMap<TurnId, u64>,
    pub trace_scroll_handles: &'a mut HashMap<String, ScrollHandle>,
    pub trace_started_at: &'a mut HashMap<String, Instant>,
    pub trace_elapsed_ms: &'a mut HashMap<String, u64>,
    pub expanded_traces: &'a mut HashSet<String>,
    pub collapsed_traces: &'a mut HashSet<String>,
    pub exec_sessions: &'a mut Vec<ExecSessionSnapshot>,
    pub output_tail: &'a mut Vec<(ToolCallId, String)>,
    pub streaming: &'a mut Vec<(BlockId, qaqh_protocol::BlockKind, String)>,
    pub arg_stream: &'a mut Vec<ArgStream>,
    pub transcript_before_ord: &'a mut Option<u64>,
}

impl<'a> BudgetView<'a> {
    pub fn of(store: &'a mut SessionStore) -> Self {
        Self {
            entries: &mut store.entries,
            turns: &mut store.turns,
            tools: &mut store.tools,
            expanded_tools: &mut store.expanded_tools,
            expanded_thinking: &mut store.expanded_thinking,
            toggled_todo_cards: &mut store.toggled_todo_cards,
            turn_started_at: &mut store.turn_started_at,
            turn_elapsed_ms: &mut store.turn_elapsed_ms,
            trace_scroll_handles: &mut store.trace_scroll_handles,
            trace_started_at: &mut store.trace_started_at,
            trace_elapsed_ms: &mut store.trace_elapsed_ms,
            expanded_traces: &mut store.expanded_traces,
            collapsed_traces: &mut store.collapsed_traces,
            exec_sessions: &mut store.exec_sessions,
            output_tail: &mut store.output_tail,
            streaming: &mut store.streaming,
            arg_stream: &mut store.arg_stream,
            transcript_before_ord: &mut store.transcript_before_ord,
        }
    }

    /// 应用一次滑窗策略;返回是否裁掉了头部(调用方据此重置列表高度)。
    pub fn apply(&mut self, allow_head_trim: bool) -> bool {
        let trimmed = self.trim_entries(allow_head_trim);
        if trimmed
            || self.turns.len() > MAX_TURNS
            || self.tools.len() > MAX_TOOLS_EXTRA * 2
        {
            self.trim_related();
        }
        self.trim_exec_sessions();
        trimmed
    }

    /// 跟底才裁头部(零跳屏不变量):从头部裁回 `ENTRIES_TARGET` 并前移翻页游标。
    fn trim_entries(&mut self, allow_head_trim: bool) -> bool {
        if !allow_head_trim || self.entries.len() <= ENTRIES_HIGH_WATER {
            return false;
        }
        let excess = self.entries.len() - ENTRIES_TARGET;
        self.entries.drain(..excess);
        *self.transcript_before_ord = self.entries.first().map(|block| block.ord);
        true
    }

    /// 联动裁剪:只保留被存活块/工具引用或仍属最近窗口的关联集合。
    fn trim_related(&mut self) {
        let live_calls: HashSet<&ToolCallId> = self
            .entries
            .iter()
            .filter_map(|block| block.tool_call_id.as_ref())
            .collect();
        let mut live_turns: HashSet<&TurnId> = self
            .entries
            .iter()
            .filter_map(|block| block.turn_id.as_ref())
            .collect();

        let keep_from = self.tools.len().saturating_sub(MAX_TOOLS_EXTRA);
        let mut index = 0usize;
        self.tools.retain(|tool| {
            let keep = index >= keep_from || live_calls.contains(&tool.tool_call_id);
            index += 1;
            keep
        });
        for tool in self.tools.iter() {
            if let Some(turn_id) = tool.turn_id.as_ref() {
                live_turns.insert(turn_id);
            }
        }

        let keep_from = self.turns.len().saturating_sub(MAX_TURNS);
        let mut index = 0usize;
        self.turns.retain(|turn| {
            let keep = index >= keep_from || live_turns.contains(&turn.turn_id);
            index += 1;
            keep
        });

        let tool_ids: HashSet<&ToolCallId> = self.tools.iter().map(|tool| &tool.tool_call_id).collect();
        let live_turn_ids: HashSet<&TurnId> =
            self.turns.iter().map(|turn| &turn.turn_id).collect();
        let live_blocks: HashSet<&BlockId> =
            self.entries.iter().map(|block| &block.block_id).collect();
        let streaming_blocks: HashSet<&BlockId> =
            self.streaming.iter().map(|slot| &slot.0).collect();

        self.expanded_tools
            .retain(|id| tool_ids.contains(id) || live_calls.contains(id));
        self.toggled_todo_cards
            .retain(|id| tool_ids.contains(id) || live_calls.contains(id));
        self.expanded_thinking
            .retain(|id| live_blocks.contains(id) || streaming_blocks.contains(id));
        self.turn_started_at.retain(|id, _| live_turn_ids.contains(id));
        self.turn_elapsed_ms.retain(|id, _| live_turn_ids.contains(id));

        // 过程视窗键是 `trace-<anchor>`(anchor = 当前块下标),锚点出窗即失效。
        let entries_len = self.entries.len();
        let live_trace = |key: &str| -> bool {
            key.strip_prefix("trace-")
                .and_then(|anchor| anchor.parse::<usize>().ok())
                .is_some_and(|anchor| anchor <= entries_len)
        };
        self.trace_scroll_handles.retain(|key, _| live_trace(key));
        self.trace_started_at.retain(|key, _| live_trace(key));
        self.trace_elapsed_ms.retain(|key, _| live_trace(key));
        self.expanded_traces.retain(|key| live_trace(key));
        self.collapsed_traces.retain(|key| live_trace(key));

        // 未被任何保留工具引用的输出尾窗一律释放。
        self.output_tail
            .retain(|slot| tool_ids.contains(&slot.0) || live_calls.contains(&slot.0));
        self.arg_stream
            .retain(|slot| tool_ids.contains(&slot.call_id) || live_calls.contains(&slot.call_id));
    }

    /// 执行会话:未结束全留 + 最近 `MAX_FINISHED_EXEC_SESSIONS` 条终态,终态尾窗截到 2 KiB。
    fn trim_exec_sessions(&mut self) {
        if self.exec_sessions.len() > MAX_FINISHED_EXEC_SESSIONS {
            let finished = self
                .exec_sessions
                .iter()
                .filter(|exec| exec.finished)
                .count();
            let mut drop_finished = finished.saturating_sub(MAX_FINISHED_EXEC_SESSIONS);
            self.exec_sessions.retain(|exec| {
                if exec.finished && drop_finished > 0 {
                    drop_finished -= 1;
                    return false;
                }
                true
            });
        }
        for exec in self.exec_sessions.iter_mut() {
            if exec.finished
                && exec.output_preview.len() > FINISHED_EXEC_PREVIEW_MAX_BYTES
            {
                truncate_tail_bytes(&mut exec.output_preview, FINISHED_EXEC_PREVIEW_MAX_BYTES);
            }
        }
    }
}

/// 跟底滑窗入口:跟底才裁头部,用户向上翻阅历史时绝不自动裁。
pub(crate) fn enforce(store: &mut SessionStore, allow_head_trim: bool) -> bool {
    let trimmed = BudgetView::of(store).apply(allow_head_trim);
    if trimmed {
        store.timeline_list.reset(store.entries.len() + 1);
    }
    trimmed
}

/// 工具进入终态即释放其输出尾窗(会话结束后不再持有输出尾部)。
pub(crate) fn retain_live_output_tail(
    output_tail: &mut Vec<(ToolCallId, String)>,
    call: &ToolCallView,
) {
    if matches!(
        call.status,
        qaqh_protocol::ToolCallStatus::Succeeded
            | qaqh_protocol::ToolCallStatus::Failed
            | qaqh_protocol::ToolCallStatus::Cancelled
    ) {
        output_tail.retain(|slot| slot.0 != call.tool_call_id);
    }
}

/// 非活跃会话压缩:释放终端网格实体,块裁到最近 `COMPACT_INACTIVE_ENTRIES` 块并清旧投影。
pub(crate) fn compact_inactive(store: &mut SessionStore) {
    store.terminal_panel.release_view();
    store.timeline_items = std::sync::Arc::new(Vec::new());
    store.timeline_cache = None;
    if store.entries.len() > COMPACT_INACTIVE_ENTRIES {
        let excess = store.entries.len() - COMPACT_INACTIVE_ENTRIES;
        store.entries.drain(..excess);
        store.transcript_before_ord = store.entries.first().map(|block| block.ord);
        store.timeline_list.reset(store.entries.len() + 1);
    }
    BudgetView::of(store).trim_related();
}

/// 就地把字符串截到末尾 `budget` 字节(UTF-8 边界对齐)。
fn truncate_tail_bytes(text: &mut String, budget: usize) {
    if text.len() <= budget {
        return;
    }
    let mut start = text.len() - budget;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}
