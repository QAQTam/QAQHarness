//! 权威 `SessionEvent` 摄入。快照整体替换不在这里。

use super::*;

impl TimelineModel {
    pub(crate) fn bump(&mut self) {
        self.version += 1;
    }

    // ───────────── 压缩卡 / 会话级终态（backend-v3 暂无 wire 生产者）─────────────
    //
    // v3 的事件词表不再携带 CompactStarted/Progress/Finished 三帧，也没有第二条
    // 「对话频道」终态：压缩以 `TimelineEntry::Compaction` 落 timeline，回合终态由
    // `TurnEnded` 表达。下面五个方法保留**模型层**能力（渲染管线仍在消费
    // `in_flight_compact` / `compaction_marks`），供执行会话/手动压缩 UI 重新接线
    // 时复用；生产路径当前无人调用（dead_code 显式豁免，见 impl 头）。

    /// 权威压缩事实到达（旧 `CompactionApplied`）：收尾瞬态卡并落锚点。
    #[allow(dead_code)]
    pub fn record_compaction(&mut self, context_revision: u64) {
        let cleared = self.in_flight_compact.take().is_some();
        if self
            .compaction_marks
            .iter()
            .any(|mark| mark.context_revision == context_revision)
        {
            if cleared {
                self.bump();
            }
            return;
        }
        self.compaction_marks.push(CompactionMark {
            after_turn_id: self.turns.last().map(|turn| turn.turn_id.clone()),
            context_revision,
        });
        self.bump();
    }

    /// 开一张压缩卡（旧 `CompactStarted`）。按 `compact_id` 幂等，不叠两张。
    #[allow(dead_code)]
    pub fn begin_compact(&mut self, compact_id: String, turns_total: u32, turns_keeping: u32) {
        if self
            .in_flight_compact
            .as_ref()
            .is_some_and(|c| c.compact_id == compact_id)
        {
            return;
        }
        self.in_flight_compact = Some(InFlightCompact {
            compact_id,
            turns_total,
            turns_keeping,
            summary: String::new(),
        });
        self.bump();
    }

    /// 刷新卡的摘要文本（旧 `CompactProgress`；累计全文，整帧替换）。
    #[allow(dead_code)]
    pub fn update_compact(&mut self, compact_id: &str, summary: String) {
        let Some(card) = self.in_flight_compact.as_mut() else {
            return;
        };
        if card.compact_id != compact_id || card.summary == summary {
            return;
        }
        card.summary = summary;
        self.bump();
    }

    /// 收卡（旧 `CompactFinished`），返回被收掉的卡（`None` = 本地没有这张卡）。
    #[allow(dead_code)]
    pub fn finish_compact(&mut self, compact_id: &str) -> Option<InFlightCompact> {
        if self
            .in_flight_compact
            .as_ref()
            .is_some_and(|card| card.compact_id == compact_id)
        {
            self.in_flight_compact.take().inspect(|_| self.bump())
        } else {
            None
        }
    }

    /// 会话级完整终态落模型（旧对话频道的兜底封口路径）。
    /// v3 起只有 `TurnEnded` 一条封口路；保留给「单流丢帧」的模型层兜底。
    #[allow(dead_code)]
    pub fn seal_turn_from_conversation(&mut self, turn_id: &str, state: TimelineTurnState) -> bool {
        if state == TimelineTurnState::Running {
            return false;
        }
        let Some(turn) = self.turns.iter_mut().find(|t| t.turn_id == turn_id) else {
            return false;
        };
        if !turn.is_streaming() {
            return false;
        }
        turn.state = state;
        turn.sealed = true;
        discard_sealed_reasoning(turn);
        self.bump();
        true
    }

    /// 某回合的权威墙钟（`None` = 未知）。
    pub fn turn_started_at_ms(&self, turn_id: &str) -> Option<u64> {
        self.turns
            .iter()
            .find(|turn| turn.turn_id == turn_id)
            .and_then(|turn| turn.started_at_ms)
    }

    /// 摄入一条权威 `SessionEvent`（幂等）。
    ///
    /// **时序事实**（V3 单流）：`TurnStarted` 先于任何块事件到达；`AnswerDelta` /
    /// `ReasoningDelta` / `ToolOutputDelta` 不带 `turn_id`（它们靠 `block_id` /
    /// `tool_call_id` 归位），所以块在没有权威 `TimelineAppended` 之前挂到**最新
    /// 回合**上；`TimelineAppended` 到达时按权威 `turn_id` 重新归位（同 id 覆盖）。
    /// 这不是猜测：协议保证每个块必有且仅有一次 `TimelineAppended`（`ord` 是权威序号）。
    ///
    /// `cache` 是按内容哈希取回的外置正文（`ContentRef::Blob`），缺失时显式渲染
    /// 占位文案，绝不把「还没取回来」静默当成空内容。
    pub fn apply_event(
        &mut self,
        event: &SessionEvent,
        cache: &HashMap<String, String>,
    ) -> ApplyOutcome {
        use SessionEvent as E;
        match event {
            E::TurnStarted {
                turn_id,
                started_at_ms,
                ..
            } => {
                self.open_turn(turn_id.as_str(), Some(*started_at_ms));
                ApplyOutcome::Applied
            }
            E::TimelineAppended { block, .. } => self.upsert_block_view(block, cache),
            E::AnswerDelta { block_id, text, .. } => {
                self.append_stream_text(block_id.as_str(), TimelineBlockKind::Text, text)
            }
            E::ReasoningDelta { block_id, text, .. } => {
                self.append_stream_text(block_id.as_str(), TimelineBlockKind::Reasoning, text)
            }
            E::BlockFinal {
                block_id, content, ..
            } => self.seal_block_text(block_id.as_str(), content, cache),
            E::ToolCallUpdated { call, .. } => self.upsert_tool_view(call, cache),
            E::ToolArgumentsDelta {
                tool_call_id,
                tool_name,
                lines_added,
                lines_removed,
                args_complete,
                ..
            } => self.stream_tool_args(
                tool_call_id.as_str(),
                tool_name,
                *lines_added,
                *lines_removed,
                *args_complete,
            ),
            E::ToolOutputDelta {
                tool_call_id, text, ..
            } => self.append_tool_output(tool_call_id.as_str(), text),
            E::TurnFinished {
                turn_id, terminal, ..
            } => self.seal_turn(turn_id.as_str(), terminal),
            E::PinnedCompactionChanged { summary, .. } => match summary {
                Some(compaction) => {
                    self.record_compaction(compaction.pinned_at_ms);
                    ApplyOutcome::Applied
                }
                None => {
                    if self.compaction_marks.is_empty() {
                        ApplyOutcome::Unchanged
                    } else {
                        self.compaction_marks.clear();
                        self.bump();
                        ApplyOutcome::Applied
                    }
                }
            },
            // 其余事件属于 app 层状态域（活动/交互/元信息/执行会话），不进 transcript。
            _ => ApplyOutcome::Unchanged,
        }
    }

    /// 取回合下标；`turn_id` 不在窗口内返回 `None`。
    fn turn_index_of(&self, turn_id: &str) -> Option<usize> {
        self.turns.iter().position(|turn| turn.turn_id == turn_id)
    }

    /// 打开（或原地 reopen）一个回合。
    ///
    /// reopen 与后端同律：daemon 重启后 worker 的回合计数可能滞后，把已 sealed 的
    /// `turn_id` 复用给新输入，此时后端原地重置该回合而不是报重复——客户端不同步
    /// 这一步就会把新旧内容混在同一回合里（上一轮 rounds 残留）。
    fn open_turn(&mut self, turn_id: &str, started_at_ms: Option<u64>) {
        match self.turn_index_of(turn_id) {
            None => {
                self.turns.push(Turn {
                    turn_id: turn_id.to_owned(),
                    turn_index: None,
                    started_at_ms,
                    user_text: String::new(),
                    state: TimelineTurnState::Running,
                    failure: None,
                    sealed: false,
                    offloaded: false,
                    thinking: ThinkingStats::default(),
                    rounds: Vec::new(),
                });
            }
            Some(index) => {
                let turn = &mut self.turns[index];
                if turn.sealed {
                    turn.sealed = false;
                    turn.state = TimelineTurnState::Running;
                    turn.failure = None;
                    turn.rounds.clear();
                    turn.thinking = ThinkingStats::default();
                }
                if let Some(started_at_ms) = started_at_ms {
                    turn.started_at_ms = Some(started_at_ms);
                }
            }
        }
        self.bump();
    }

    /// 最新回合（流式增量在没有 `turn_id` 时的归位锚）。
    fn current_turn_index(&self) -> Option<usize> {
        self.turns.len().checked_sub(1)
    }

    fn round_mut(&mut self, turn_index: usize) -> &mut Round {
        // V3 的块是**扁平**的（权威序号 `ord`），没有后端 "round" 概念；渲染层
        // 只把 rounds 当块容器（`flat_map(blocks)`），所以固定单轮即可。
        let turn = &mut self.turns[turn_index];
        if turn.rounds.is_empty() {
            turn.rounds.push(Round {
                round_num: 0,
                sealed: false,
                is_final: true,
                blocks: Vec::new(),
            });
        }
        &mut turn.rounds[0]
    }

    /// 把权威 `BlockView` 落到回合的块列表（同 id 覆盖，幂等）。
    fn upsert_block_view(
        &mut self,
        block: &BlockView,
        cache: &HashMap<String, String>,
    ) -> ApplyOutcome {
        let Some(turn_id) = block.turn_id.as_ref() else {
            // 会话级横幅（`turn_id == None`）没有回合锚：transcript 不投影它
            // （横幅由状态栏/会话头表达），显式忽略而不是挂到错误回合上。
            return ApplyOutcome::Unchanged;
        };
        let turn_id = turn_id.as_str().to_owned();
        if self.turn_index_of(&turn_id).is_none() {
            self.open_turn(&turn_id, None);
        }
        let Some(turn_index) = self.turn_index_of(&turn_id) else {
            return ApplyOutcome::Missing;
        };
        let Some(kind) = block_kind(block.kind) else {
            // ToolResult 等非渲染块：输出权威在工具卡，不进 transcript。
            return ApplyOutcome::Unchanged;
        };
        let Some(block_id) = model_block_id(block) else {
            self.dropped_missing_block += 1;
            return ApplyOutcome::Missing;
        };
        let text = content_text(&block.content, cache);
        if block.kind == BlockKind::User {
            // 用户输入的单源是 `turn.user_text`（吸顶 pin / 导出 / 「❯」行都读它）；
            // 不落 `round.blocks`，否则投影层会把它再画成一条 Assistant 文本
            // （消息区出现两条同样的用户消息）。
            let turn = &mut self.turns[turn_index];
            if !text.is_empty() {
                turn.user_text = text.clone();
            }
            self.bump();
            return ApplyOutcome::Applied;
        }
        // 从**其它**回合摘掉同名块（`TimelineAppended` 可能迟于流式增量到达，块先
        // 落在上一回合的临时锚上）。
        for (index, turn) in self.turns.iter_mut().enumerate() {
            if index == turn_index {
                continue;
            }
            if let Some(round) = turn.rounds.first_mut() {
                round
                    .blocks
                    .retain(|existing| existing.block_id != block_id);
            }
        }
        let tool = block.tool_call_id.as_ref().and_then(|call_id| {
            tool_card_by_id(self, call_id.as_str())
                .or_else(|| (block.kind == BlockKind::ToolCall).then(empty_tool_card))
        });
        let round = self.round_mut(turn_index);
        match round
            .blocks
            .iter()
            .position(|existing| existing.block_id == block_id)
        {
            Some(index) => {
                let existing = &mut round.blocks[index];
                existing.kind = kind;
                if !text.is_empty() {
                    existing.text = text;
                }
                if let Some(tool) = tool {
                    existing.tool = Some(tool);
                }
                existing.touch();
            }
            None => round.blocks.push(Block {
                block_id,
                block_order: block.ord as u32,
                kind,
                state: TimelineBlockState::Open,
                text,
                tool,
                last_fragment: 0,
                rev: 1,
            }),
        }
        self.bump();
        ApplyOutcome::Applied
    }

    /// 流式文本增量归位到块（块不存在则按类别开一个）。
    fn append_stream_text(
        &mut self,
        block_id: &str,
        kind: TimelineBlockKind,
        delta: &str,
    ) -> ApplyOutcome {
        if delta.is_empty() {
            return ApplyOutcome::Unchanged;
        }
        let Some(turn_index) = self.current_turn_index() else {
            self.dropped_missing_turn += 1;
            return ApplyOutcome::Missing;
        };
        let round = self.round_mut(turn_index);
        match round
            .blocks
            .iter_mut()
            .find(|existing| existing.block_id == block_id)
        {
            Some(block) => {
                block.text.push_str(delta);
                block.kind = kind;
                block.touch();
            }
            None => round.blocks.push(Block {
                block_id: block_id.to_owned(),
                block_order: round.blocks.len() as u32,
                kind,
                state: TimelineBlockState::Open,
                text: delta.to_owned(),
                tool: None,
                last_fragment: 0,
                rev: 1,
            }),
        }
        self.bump();
        ApplyOutcome::Applied
    }

    /// `BlockFinal`：全文以引用给出，整块替换并封口。
    fn seal_block_text(
        &mut self,
        block_id: &str,
        content: &ContentRef,
        cache: &HashMap<String, String>,
    ) -> ApplyOutcome {
        let text = content_text(content, cache);
        let mut found = false;
        for turn in &mut self.turns {
            for round in &mut turn.rounds {
                if let Some(block) = round
                    .blocks
                    .iter_mut()
                    .find(|existing| existing.block_id == block_id)
                {
                    if block.text != text {
                        block.text = text.clone();
                    }
                    block.state = TimelineBlockState::Sealed;
                    block.touch();
                    found = true;
                }
            }
        }
        if !found {
            self.dropped_missing_block += 1;
            return ApplyOutcome::Missing;
        }
        self.bump();
        ApplyOutcome::Applied
    }

    /// `ToolCallUpdated`：整卡替换（跨页归属键是 `tool_call_id`）。
    fn upsert_tool_view(
        &mut self,
        call: &ToolCallView,
        cache: &HashMap<String, String>,
    ) -> ApplyOutcome {
        let tool = tool_from_view(call, cache);
        let terminal = tool_is_terminal(&tool);
        let anchored = call
            .turn_id
            .as_ref()
            .map(|turn_id| turn_id.as_str().to_owned())
            .filter(|turn_id| self.turn_index_of(turn_id).is_some())
            .or_else(|| self.turns.last().map(|turn| turn.turn_id.clone()));
        let Some(turn_id) = anchored else {
            self.dropped_missing_turn += 1;
            return ApplyOutcome::Missing;
        };
        let Some(turn_index) = self.turn_index_of(&turn_id) else {
            return ApplyOutcome::Missing;
        };
        let block_id = call.tool_call_id.as_str().to_owned();
        let fresh_state = if terminal {
            TimelineBlockState::Sealed
        } else {
            TimelineBlockState::Open
        };
        let round = self.round_mut(turn_index);
        match round
            .blocks
            .iter_mut()
            .find(|block| block.block_id == block_id)
        {
            Some(block) => {
                block.kind = TimelineBlockKind::Tool;
                block.tool = Some(ToolCard::from(tool));
                block.state = fresh_state;
                block.touch();
            }
            None => round.blocks.push(Block {
                block_id,
                block_order: round.blocks.len() as u32,
                kind: TimelineBlockKind::Tool,
                state: fresh_state,
                text: String::new(),
                tool: Some(ToolCard::from(tool)),
                last_fragment: 0,
                rev: 1,
            }),
        }
        self.bump();
        ApplyOutcome::Applied
    }

    /// 参数流式增量：只更新「还在涨」的估算数字，不碰权威字段。
    fn stream_tool_args(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        lines_added: Option<u32>,
        lines_removed: Option<u32>,
        args_complete: bool,
    ) -> ApplyOutcome {
        let Some(card) = self.find_tool_card_mut(tool_call_id) else {
            self.dropped_missing_block += 1;
            return ApplyOutcome::Missing;
        };
        if card.name.is_empty() {
            card.name = tool_name.to_string();
        }
        if card.state == TimelineToolState::Prepared {
            card.state = TimelineToolState::Running;
        }
        card.stream_estimate = if args_complete {
            None
        } else {
            Some(StreamEstimate {
                add: lines_added.unwrap_or(0),
                del: lines_removed.unwrap_or(0),
            })
        };
        self.bump();
        ApplyOutcome::Applied
    }

    /// 执行输出增量（`exec` 流式）：按 bash 进度语义折叠回车覆盖。
    fn append_tool_output(&mut self, tool_call_id: &str, text: &str) -> ApplyOutcome {
        if text.is_empty() {
            return ApplyOutcome::Unchanged;
        }
        let Some(card) = self.find_tool_card_mut(tool_call_id) else {
            self.dropped_missing_block += 1;
            return ApplyOutcome::Missing;
        };
        let is_bash = matches!(
            card.name.as_str(),
            "bash" | "exec" | "shell" | "pwsh" | "powershell"
        );
        let mut buf = std::mem::take(&mut card.progress);
        if is_bash {
            card.progress_truncated |= apply_bash_progress(&mut buf, text);
        } else {
            buf.push_str(text);
            card.progress_truncated |= retain_utf8_tail(&mut buf, MAX_PROGRESS_LEN);
        }
        card.progress = buf;
        card.progress_bytes_total = card.progress_bytes_total.saturating_add(text.len() as u64);
        if card.state == TimelineToolState::Prepared {
            card.state = TimelineToolState::Running;
        }
        self.bump();
        ApplyOutcome::Applied
    }

    fn find_tool_card_mut(&mut self, tool_call_id: &str) -> Option<&mut ToolCard> {
        for turn in &mut self.turns {
            for round in &mut turn.rounds {
                for block in &mut round.blocks {
                    if let Some(tool) = &mut block.tool
                        && tool.tool_call_id == tool_call_id
                    {
                        return Some(tool);
                    }
                }
            }
        }
        None
    }

    /// `TurnFinished`：终态单调，封口并丢弃 reasoning body（只留聚合计数）。
    fn seal_turn(&mut self, turn_id: &str, terminal: &TurnTerminal) -> ApplyOutcome {
        let state = terminal_state(terminal);
        let failure = match terminal {
            TurnTerminal::Failed { code, message } => Some(TimelineFailure {
                code: code.clone(),
                message: message.clone(),
                retryable: false,
                recovery_hint: None,
            }),
            _ => None,
        };
        let Some(turn) = self.turns.iter_mut().find(|turn| turn.turn_id == turn_id) else {
            self.dropped_missing_turn += 1;
            return ApplyOutcome::Missing;
        };
        // 终态一旦成立不可回退（协议铁律）：**先到的终态赢**，后续任何终态事件
        // 都只算幂等重放（含「成功后又被报失败」这类上游自相矛盾的投递）。
        if turn.sealed {
            return ApplyOutcome::Unchanged;
        }
        turn.state = state;
        turn.failure = failure;
        turn.sealed = true;
        for round in &mut turn.rounds {
            round.sealed = true;
        }
        discard_sealed_reasoning(turn);
        self.bump();
        ApplyOutcome::Applied
    }
}

/// `BlockKind` → 渲染类别。
pub(super) fn block_kind(kind: BlockKind) -> Option<TimelineBlockKind> {
    match kind {
        BlockKind::User | BlockKind::Answer => Some(TimelineBlockKind::Text),
        BlockKind::Reasoning => Some(TimelineBlockKind::Reasoning),
        BlockKind::ToolCall => Some(TimelineBlockKind::Tool),
        BlockKind::System => Some(TimelineBlockKind::Notice),
    }
}

/// 块在模型里的归属键。
///
/// 工具卡以 `tool_call_id` 为唯一键（`ToolCallView` 无 block_id 字段，跨页与事件
/// 归属都靠 call_id）；后端 ToolCall 行的 ULID `block_id` 仅作权威排序序号。其余块
/// 用内核 `block_id`。ToolCall 缺 call_id 属协议畸形 → `None`（fail-closed）。
pub(super) fn model_block_id(block: &BlockView) -> Option<String> {
    if block.kind == BlockKind::ToolCall {
        block.tool_call_id.as_ref().map(|id| id.as_str().to_owned())
    } else {
        Some(block.block_id.as_str().to_owned())
    }
}

/// 解析一段正文引用（内联直取、窗口取预览、Blob 走内容缓存）。
///
/// Blob 未取回时给出**显式占位**而不是空串：空串会让用户以为工具什么都没输出
/// （与 B1「丢弃必须可见」同一条纪律）。
pub(super) fn content_text(content: &ContentRef, cache: &HashMap<String, String>) -> String {
    match content {
        ContentRef::Inline { text } => text.clone(),
        ContentRef::Windowed {
            preview,
            start_offset,
            total_bytes,
        } => {
            if *total_bytes > preview.len() as u64 {
                format!(
                    "{preview}\n… [窗口预览 {}..{} / {total_bytes} 字节]",
                    start_offset,
                    start_offset + preview.len() as u64
                )
            } else {
                preview.clone()
            }
        }
        ContentRef::Blob { hash, len } => {
            let key = hash.to_hex();
            match cache.get(&key) {
                Some(text) => text.clone(),
                None => {
                    let head: String = key.chars().take(12).collect();
                    format!("[正文待取回 {head}… · {len} 字节]")
                }
            }
        }
    }
}

/// 工具卡骨架（只有 id，其余待 `ToolCallUpdated` 补齐）。
fn empty_tool_card() -> ToolCard {
    ToolCard {
        tool_call_id: String::new(),
        name: String::new(),
        state: TimelineToolState::Prepared,
        summary: None,
        args_json: None,
        output: None,
        diff: None,
        progress: String::new(),
        progress_truncated: false,
        progress_bytes_total: 0,
        progress_stream: None,
        metrics: None,
        failure: None,
        permission: None,
        exit_code: None,
        exec_session_id: None,
        completed_at_ms: None,
        stream_estimate: None,
        view: None,
    }
}

/// 按 id 在模型里找一张工具卡的快照（用于把 `BlockView.tool_call_id` 接上）。
fn tool_card_by_id(model: &TimelineModel, tool_call_id: &str) -> Option<ToolCard> {
    for turn in &model.turns {
        for round in &turn.rounds {
            for block in &round.blocks {
                if let Some(tool) = &block.tool
                    && tool.tool_call_id == tool_call_id
                {
                    return Some(tool.clone());
                }
            }
        }
    }
    None
}

/// 工具状态是否已终态（终态不可回退）。
fn tool_is_terminal(tool: &crate::app::transcript_view::TimelineTool) -> bool {
    matches!(
        tool.state,
        TimelineToolState::Succeeded | TimelineToolState::Failed | TimelineToolState::Cancelled
    )
}

/// `ToolCallStatus` → 展示状态。
fn tool_state(status: ToolCallStatus) -> TimelineToolState {
    match status {
        ToolCallStatus::Pending => TimelineToolState::Prepared,
        ToolCallStatus::AwaitingInteraction
        | ToolCallStatus::Running
        | ToolCallStatus::Cancelling => TimelineToolState::Running,
        // `yielded`（长驻命令把控制权交还模型）由 `tool_from_view` 单独判定，
        // 这里只映射普通成功。
        ToolCallStatus::Succeeded => TimelineToolState::Succeeded,
        ToolCallStatus::Failed | ToolCallStatus::Indeterminate => TimelineToolState::Failed,
        ToolCallStatus::Cancelled => TimelineToolState::Cancelled,
    }
}

/// `ToolCallView` → 工具卡（`view` 是富卡片的唯一来源，`ADR-0046`）。
pub(super) fn tool_from_view(
    call: &ToolCallView,
    cache: &HashMap<String, String>,
) -> crate::app::transcript_view::TimelineTool {
    use crate::app::transcript_view::{TimelineFailure, TimelineTool, TimelineToolMetrics};
    let view = call.view.clone();
    let exit_code = match &view {
        Some(ToolArtifactView::ExecOutput { exit_code, .. }) => *exit_code,
        _ => None,
    };
    // yielded（`ExecOutput.yielded`）= 命令仍在后台跑、控制权已交还模型：这是
    // 独立状态，不能画成「已完成」，也不能继续画转圈。
    let yielded = matches!(
        &view,
        Some(ToolArtifactView::ExecOutput { yielded: true, .. })
    );
    TimelineTool {
        tool_call_id: call.tool_call_id.as_str().to_owned(),
        name: call.tool_name.clone(),
        state: if yielded {
            TimelineToolState::Backgrounded
        } else {
            tool_state(call.status)
        },
        summary: call.description.clone(),
        args_json: content_text_opt(&call.args, cache),
        output: content_text_opt(&call.output, cache),
        diff: content_text_opt(&call.diff, cache),
        // 流式进度由 `ToolOutputDelta` 单独累积（这里不覆盖已有进度）。
        progress: String::new(),
        progress_truncated: call.output_truncated,
        progress_stream: None,
        progress_bytes_total: call
            .metrics
            .as_ref()
            .map(|metrics| metrics.progress_bytes_total)
            .unwrap_or(0),
        metrics: call.metrics.as_ref().map(TimelineToolMetrics::from),
        failure: call.failure.as_ref().map(TimelineFailure::from),
        permission: None,
        exit_code,
        exec_session_id: call
            .exec_session_id
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        completed_at_ms: call.finished_at_ms,
        view,
    }
}

fn content_text_opt(
    content: &Option<ContentRef>,
    cache: &HashMap<String, String>,
) -> Option<String> {
    content.as_ref().map(|content| content_text(content, cache))
}

/// `TurnTerminal` → 回合展示状态。
pub(super) fn terminal_state(terminal: &TurnTerminal) -> TimelineTurnState {
    match terminal {
        TurnTerminal::Completed => TimelineTurnState::Completed,
        TurnTerminal::Failed { .. } => TimelineTurnState::Failed,
        TurnTerminal::Cancelled { .. } | TurnTerminal::Interrupted { .. } => {
            TimelineTurnState::Cancelled
        }
    }
}
