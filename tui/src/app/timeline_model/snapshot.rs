//! 快照替换、外置正文回填与历史页前插。

use super::events::{block_kind, content_text, model_block_id, terminal_state, tool_from_view};
use super::*;

impl TimelineModel {
    /// 快照整体替换（re-baseline / 打开标签页）。
    ///
    /// 快照是**点时刻**状态，投递可能晚于它描述的时刻：长会话里重连 / 分页触发的
    /// rebaseline，其快照可能截于「回合封口之前」而在封口**之后**才到达，把已经
    /// 看到终态的回合退回 Running。回合状态是**单调**的（Running → 终态；唯一反向
    /// 路径是后端显式 reopen，那是实时 `TurnStarted`），所以这里只允许前进。
    pub fn replace_from_snapshot(
        &mut self,
        snapshot: &SessionSnapshot,
        cache: &HashMap<String, String>,
    ) {
        let mut blocks_by_turn: HashMap<String, Vec<BlockView>> = HashMap::new();
        for block in &snapshot.tail_blocks {
            let Some(turn_id) = block.turn_id.as_ref() else {
                continue;
            };
            blocks_by_turn
                .entry(turn_id.as_str().to_owned())
                .or_default()
                .push(block.clone());
        }
        let known = std::mem::take(&mut self.turns);
        self.turns = snapshot
            .turns
            .iter()
            .map(|summary| {
                let turn_id = summary.turn_id.as_str().to_owned();
                let authority = blocks_by_turn.get(&turn_id).cloned().unwrap_or_default();
                let fresh = Turn::from_snapshot(summary, &authority, &snapshot.tool_calls, cache);
                if let Some(stale_snapshot) = known
                    .iter()
                    .find(|k| k.turn_id == turn_id && k.sealed && !fresh.sealed)
                {
                    // 内存里已见终态、快照却说还在跑 → 快照比内存旧，保留内存版本。
                    return stale_snapshot.clone();
                }
                fresh
            })
            .collect();
        // 流已开但快照窗口还没覆盖到的**未封口**回合（TurnStarted 先到）：保留，
        // 否则新回合会在 rebaseline 时凭空消失。
        for turn in known {
            if !turn.sealed && !self.turns.iter().any(|k| k.turn_id == turn.turn_id) {
                self.turns.push(turn);
            }
        }
        self.turns
            .sort_by_key(|turn| turn.turn_index.unwrap_or(u64::MAX));
        self.has_more = snapshot.turns.len() as u32 >= SESSION_TURN_WINDOW;
        self.total_turns = self.total_turns.max(self.turns.len() + self.dropped_turns);
        self.rebaseline_epoch = self.rebaseline_epoch.saturating_add(1);
        self.bump();
    }

    /// 外置正文取回后回填到模型（占位文案 → 真文本）。
    ///
    /// 占位由 [`content_text`] 生成（`[正文待取回 <hex 前 12 位>… · N 字节]`）。
    /// 这里按同一前缀匹配替换：块正文、工具卡的 args/output/diff 都覆盖。返回是否
    /// 真有替换——调用方据此决定重绘。
    pub fn hydrate_content(&mut self, content_id: &str, text: &str) -> bool {
        let head: String = content_id.chars().take(12).collect();
        let marker = format!("[正文待取回 {head}");
        let mut changed = false;
        for turn in &mut self.turns {
            if turn.user_text.starts_with(&marker) && turn.user_text != text {
                turn.user_text = text.to_owned();
                changed = true;
            }
            for round in &mut turn.rounds {
                for block in &mut round.blocks {
                    if block.text.starts_with(&marker) && block.text != text {
                        block.text = text.to_owned();
                        block.touch();
                        changed = true;
                    }
                    if let Some(tool) = block.tool.as_mut() {
                        for slot in [&mut tool.args_json, &mut tool.output, &mut tool.diff] {
                            if slot
                                .as_deref()
                                .is_some_and(|value| value.starts_with(&marker))
                            {
                                *slot = Some(text.to_owned());
                                changed = true;
                            }
                        }
                    }
                }
            }
        }
        if changed {
            self.bump();
        }
        changed
    }

    /// 向上翻页：把更早的一页前插到窗口头部。
    pub fn prepend_page(&mut self, page: &TranscriptPage, cache: &HashMap<String, String>) {
        if page.blocks.is_empty() {
            self.has_more = false;
            self.bump();
            return;
        }
        let mut blocks_by_turn: HashMap<String, Vec<BlockView>> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for block in &page.blocks {
            let Some(turn_id) = block.turn_id.as_ref() else {
                continue;
            };
            let key = turn_id.as_str().to_owned();
            if !order.contains(&key) {
                order.push(key.clone());
            }
            blocks_by_turn.entry(key).or_default().push(block.clone());
        }
        let mut merged: Vec<Turn> = Vec::new();
        for turn_id in order {
            if let Some(existing) = self.turns.iter().find(|t| t.turn_id == turn_id) {
                merged.push(existing.clone());
                continue;
            }
            let blocks = blocks_by_turn.remove(&turn_id).unwrap_or_default();
            let started_at_ms = blocks.first().map(|block| block.created_at_ms);
            // 用户输入单源是 `user_text`；历史页同样从 User 块回填（块本身不落
            // `round.blocks`，否则消息区会重复一条）。
            let user_text = blocks
                .iter()
                .find(|block| block.kind == BlockKind::User)
                .map(|block| content_text(&block.content, cache))
                .unwrap_or_default();
            merged.push(Turn {
                turn_id,
                turn_index: None,
                started_at_ms,
                user_text,
                // 历史页里的回合一律按已封口呈现；权威终态随下一次快照/事件到来。
                state: TimelineTurnState::Completed,
                failure: None,
                sealed: true,
                offloaded: false,
                thinking: ThinkingStats::default(),
                rounds: vec![Round {
                    round_num: 0,
                    sealed: true,
                    is_final: true,
                    blocks: blocks
                        .iter()
                        .filter_map(|block| Block::from_view(block, &page.tool_calls, cache))
                        .collect(),
                }],
            });
        }
        let overlap: HashSet<String> = merged.iter().map(|t| t.turn_id.clone()).collect();
        for turn in self.turns.drain(..) {
            if !overlap.contains(&turn.turn_id) {
                merged.push(turn);
            }
        }
        self.turns = merged;
        self.has_more = page.next_before_ord.is_some();
        self.bump();
    }

    /// 内存中回合滑动窗口上限（对照 opencode sync 的 messages limit=100 +
    /// 窗口外裁剪）。超出时从最旧一侧丢弃并置 has_more=true——加载更早仍可用
    /// （深翻页锚点取内存窗口首回合的 `turn_index`，服务端始终是权威历史）。
    /// 裁剪内存回合窗口至 `max`（**当前无生产调用者**）。
    ///
    /// 保留原因：这是唯一能主动释放 `turns` 的入口，作为极端情况（如 daemon
    /// 未启用 offload 且会话异常长）的兜底手段。
    ///
    /// ⚠ 若重新启用：`dropped_turns` 必须随之递增（已内建），否则回合编号会
    /// 集体前移、渲染缓存全失效（见 `turn_number`）。
    #[allow(dead_code)]
    pub fn cap_turns(&mut self, max: usize) {
        if max > 0 && self.turns.len() > max {
            let drop = self.turns.len() - max;
            self.turns.drain(..drop);
            // 单调计数：回合编号靠它保持稳定（见 `turn_number`）。
            self.dropped_turns += drop;
            self.has_more = true;
            self.bump();
        }
    }

    /// 某回合的**稳定**显示编号（1-based）。
    ///
    /// 不能用 `idx + 1`：`cap_turns` 丢头部后所有编号会集体前移，导致
    /// 缓存键全失效（每回合全量重渲，实测 19/19 → 197ms 悬崖）。
    /// 优先用后端给的全局序号；实时事件不带（实测 100% 缺失）时用
    /// 「已丢弃数 + 窗口内下标」推算——两者都与窗口起点无关。
    pub fn turn_number(&self, idx: usize) -> u64 {
        match self.turns.get(idx).and_then(|t| t.turn_index) {
            Some(gi) => gi + 1,
            None => (self.dropped_turns + idx + 1) as u64,
        }
    }

    pub fn last_turn_id(&self) -> Option<&str> {
        self.turns.last().map(|t| t.turn_id.as_str())
    }

    /// 窗口内**最新回合**的 id，且仅当它仍在跑。
    ///
    /// 只认最后一个回合，而不是「最新的 running 回合」：一个会话里的回合是
    /// **串行**的，所以只要某回合后面还有更新的回合，它就**不可能**还在跑
    /// ——那是终态事件丢失或快照过期留下的幽灵。
    pub fn running_turn_id(&self) -> Option<&str> {
        self.turns
            .last()
            .filter(|turn| turn.is_streaming())
            .map(|turn| turn.turn_id.as_str())
    }

    /// 该 turn 在窗口内的运行态：`Some(true)` 仍在跑，`Some(false)` 已终态，
    /// `None` 表示已滑出窗口。
    pub fn turn_running(&self, turn_id: &str) -> Option<bool> {
        self.turns
            .iter()
            .find(|t| t.turn_id == turn_id)
            .map(|t| t.is_streaming())
    }
}

impl Block {
    /// 由权威 `BlockView` 建块（快照/历史页路径）。
    fn from_view(
        block: &BlockView,
        tools: &[ToolCallView],
        cache: &HashMap<String, String>,
    ) -> Option<Self> {
        if block.kind == BlockKind::User {
            // 用户输入权威在 `turn.user_text`（`Turn::from_snapshot` 已回填），
            // 不进块列表——进去了就会以 Assistant 文本重复投影。
            return None;
        }
        let kind = block_kind(block.kind)?;
        let block_id = model_block_id(block)?;
        let text = content_text(&block.content, cache);
        let tool = block.tool_call_id.as_ref().and_then(|call_id| {
            tools
                .iter()
                .find(|tool| tool.tool_call_id == *call_id)
                .map(|view| ToolCard::from(tool_from_view(view, cache)))
        });
        let state = match &tool {
            Some(card) => {
                if matches!(
                    card.state,
                    TimelineToolState::Succeeded
                        | TimelineToolState::Failed
                        | TimelineToolState::Cancelled
                ) {
                    TimelineBlockState::Sealed
                } else {
                    TimelineBlockState::Open
                }
            }
            None => match kind {
                TimelineBlockKind::Text
                | TimelineBlockKind::Reasoning
                | TimelineBlockKind::Notice => TimelineBlockState::Sealed,
                TimelineBlockKind::Tool => TimelineBlockState::Open,
            },
        };
        Some(Self {
            block_id,
            block_order: block.ord as u32,
            kind,
            state,
            text,
            tool,
            last_fragment: 0,
            rev: 1,
        })
    }
}

impl Turn {
    /// 由权威回合摘要 + 该回合的块建回合。
    fn from_snapshot(
        summary: &TurnSummary,
        blocks: &[BlockView],
        tools: &[ToolCallView],
        cache: &HashMap<String, String>,
    ) -> Self {
        let sealed = summary.terminal.is_some();
        let state = match &summary.terminal {
            Some(terminal) => terminal_state(terminal),
            None => TimelineTurnState::Running,
        };
        let failure = match &summary.terminal {
            Some(TurnTerminal::Failed { code, message }) => Some(TimelineFailure {
                code: code.clone(),
                message: message.clone(),
                retryable: false,
                recovery_hint: None,
            }),
            _ => None,
        };
        let user_text = blocks
            .iter()
            .find(|block| block.kind == BlockKind::User)
            .map(|block| content_text(&block.content, cache))
            .unwrap_or_default();
        let mut turn = Self {
            turn_id: summary.turn_id.as_str().to_owned(),
            turn_index: Some(summary.ordinal),
            started_at_ms: Some(summary.started_at_ms),
            user_text,
            state,
            failure,
            sealed,
            offloaded: false,
            thinking: ThinkingStats::default(),
            rounds: vec![Round {
                round_num: 0,
                sealed,
                is_final: true,
                blocks: blocks
                    .iter()
                    .filter_map(|block| Block::from_view(block, tools, cache))
                    .collect(),
            }],
        };
        discard_sealed_reasoning(&mut turn);
        turn
    }
}
