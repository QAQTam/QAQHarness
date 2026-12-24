//! transcript reducer：权威 `SessionEvent` 的唯一消费者（对照 winui
//! `block_transcript.rs` 的语义，修正为幂等可重放）。
//!
//! 快照（`SessionSnapshot` / `TranscriptPage`）整体替换模型；事件帧按单流 `seq`
//! 单调送达（`qaqh-client` 保证尾追顺序），但 reducer 本身必须对重复应用幂等
//! ——undo 后的重取、断点续传的回放都可能造成重复条目。

use std::collections::{HashMap, HashSet};

use crate::app::transcript_view::{
    TimelineBlockKind, TimelineBlockState, TimelineFailure, TimelineTool, TimelineToolState,
    TimelineTurnState,
};
use crate::protocol::{
    BlockKind, BlockView, ContentRef, SessionEvent, SessionSnapshot, ToolArtifactView,
    ToolCallStatus, ToolCallView, TranscriptPage, TurnSummary, TurnTerminal,
};

const MAX_PROGRESS_LEN: usize = 8192;
const PROGRESS_TAIL_KEEP: usize = 6144;

pub(crate) fn retain_utf8_tail(value: &mut String, max_bytes: usize) -> bool {
    if value.len() <= max_bytes {
        return false;
    }
    let mut start = value.len() - max_bytes;
    while !value.is_char_boundary(start) {
        start += 1;
    }
    value.drain(..start);
    true
}

/// 去除 ANSI/VT 转义（供 bash 进度流净化：ESC[..m/K/J 等）。
/// 不引入 regex 依赖，纯状态机，保留原 UTF-8。
pub fn strip_ansi_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // ESC
            match chars.peek() {
                Some(&'[') => {
                    chars.next(); // '['
                    // CSI: 参数直到终字节 0x40-0x7E
                    while let Some(&nc) = chars.peek() {
                        chars.next();
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(&']') => {
                    chars.next(); // ']'
                    // OSC 直到 BEL \x07 或 ESC \
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                Some(&'(') | Some(&')') | Some(&'*') | Some(&'+') => {
                    chars.next();
                    chars.next();
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// 将一次 ToolProgress chunk 合并到 progress 缓冲。
/// 语义：`\n` 换行；`\r` 回车覆写当前行（取最后非空 `\r` 段）；`\r\n` 视为换行；
/// ANSI 已剥离；末尾超长截断留尾。`\r` 仅在同 chunk 内覆写，跨 chunk 的
/// 连续覆写需同 chunk 内完成（符合 8KB/50ms 批的实际，切块边界不跨行）。
pub fn apply_bash_progress(buf: &mut String, chunk: &str) -> bool {
    if chunk.is_empty() {
        return false;
    }
    let cleaned = strip_ansi_escapes(chunk).replace("\r\n", "\n");
    if cleaned.is_empty() {
        return false;
    }
    // 按 `\n` 切，保持尾空以便还原末尾换行
    let parts: Vec<&str> = cleaned.split('\n').collect();
    for (idx, part) in parts.iter().enumerate() {
        let is_last = idx == parts.len() - 1;
        let is_tail_empty = is_last && part.is_empty() && cleaned.ends_with('\n');
        if is_tail_empty {
            continue;
        }
        let has_cr = part.contains('\r');
        let effective: &str = if has_cr {
            let segs: Vec<&str> = part.split('\r').collect();
            let mut eff = "";
            for s in segs.iter().rev() {
                if !s.is_empty() {
                    eff = *s;
                    break;
                }
            }
            eff
        } else {
            part
        };
        let is_pure_cr = has_cr && effective.is_empty();
        if idx == 0 {
            if has_cr {
                if is_pure_cr {
                    continue;
                }
                if buf.is_empty() {
                    buf.push_str(effective);
                } else if let Some(pos) = buf.rfind('\n') {
                    buf.truncate(pos + 1);
                    buf.push_str(effective);
                } else {
                    buf.clear();
                    buf.push_str(effective);
                }
            } else {
                // 跨 chunk 的 `\r` 覆盖：若 buf 当前行未以 `\n` 结束，说明上一 chunk 是
                // 以 `\r` 结尾的进度行（debian apt），下一个 plain 行应覆写同一行
                let buf_has_active_line = !buf.is_empty() && !buf.ends_with('\n');
                if buf_has_active_line {
                    if let Some(pos) = buf.rfind('\n') {
                        buf.truncate(pos + 1);
                        buf.push_str(effective);
                    } else {
                        buf.clear();
                        buf.push_str(effective);
                    }
                } else {
                    buf.push_str(effective);
                }
            }
        } else {
            buf.push('\n');
            if is_pure_cr {
                continue;
            }
            buf.push_str(effective);
        }
    }
    if cleaned.ends_with('\n') && !buf.ends_with('\n') {
        buf.push('\n');
    }
    buf.len() > MAX_PROGRESS_LEN && retain_utf8_tail(buf, PROGRESS_TAIL_KEEP)
}


/// 参数流式行数估算（`TimelineEvent::ToolEstimated` 旁路）：口径是「已吐出的
/// 参数里能数出多少行」，**不是**实际改动行。瞬态值——不进快照，终态
/// `ToolUpdated` 一到即清，故只在工具卡非终态时非 None。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamEstimate {
    pub add: u32,
    pub del: u32,
}

/// 工具卡行差数字（渲染唯一出口）。
///
/// `estimating = false` → 终态权威值（后端 `display.lines_added/removed`）；
/// `true` → 参数流式估算（`ToolEstimated` 旁路，数字还会涨）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LineStats {
    pub add: u32,
    pub del: u32,
    pub estimating: bool,
}

/// 工具卡（timeline tool 的展示镜像，progress 独立可追加）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCard {
    pub tool_call_id: String,
    pub name: String,
    pub state: TimelineToolState,
    pub summary: Option<String>,
    pub args_json: Option<String>,
    pub output: Option<String>,
    pub diff: Option<String>,
    pub progress: String,
    pub progress_truncated: bool,
    /// 契约 §5.1（P2）：本次调用累计观测字节（含被丢弃/裁剪前）——运行卡
    /// 显示 `↓ 12.3 KB`（终态以 metrics.output_bytes 为准，不重复）。
    pub progress_bytes_total: u64,
    /// 契约 §5.1（P2）：进度流标识（"stdout"|"stderr"|"mixed"；未知按 None）。
    pub progress_stream: Option<String>,
    /// 执行度量（耗时/权威输出字节/重试次数）；缺失不画。
    pub metrics: Option<crate::app::transcript_view::TimelineToolMetrics>,
    pub failure: Option<TimelineFailure>,
    pub permission: Option<crate::app::transcript_view::TimelineToolPermission>,
    /// 结构化产出视图（富卡片的唯一来源，`ADR-0046`）。
    ///
    /// 后端自 `v4.10` 起直接下发 `ToolArtifactView`，前端不再解析工具文本、也
    /// 不再维护「header/body」第二套投影——渲染层按变体出卡片。
    pub view: Option<ToolArtifactView>,
    /// 顶层退出码（`ToolArtifactView::ExecOutput` 携带）。
    pub exit_code: Option<i32>,
    /// 支撑本调用的 exec 会话（bash 家族）；ADR-0087 指针化判据。
    pub exec_session_id: Option<String>,
    /// 调用完成墙钟（epoch ms，runtime 终态发射时盖戳）；缺席不画。
    pub completed_at_ms: Option<u64>,
    /// 参数流式行数估算；None = 无（未接线 / 已终态 / 历史快照）。
    pub stream_estimate: Option<StreamEstimate>,
}

impl From<TimelineTool> for ToolCard {
    fn from(t: TimelineTool) -> Self {
        let (progress, progress_truncated) = {
            let mut progress_truncated = t.progress_truncated;
            let is_bash = matches!(
                t.name.as_str(),
                "bash" | "exec" | "shell" | "pwsh" | "powershell"
            );
            if is_bash && !t.progress.is_empty() {
                let mut buf = String::new();
                progress_truncated |= apply_bash_progress(&mut buf, &t.progress);
                (buf, progress_truncated)
            } else {
                let mut progress = t.progress;
                progress_truncated |= retain_utf8_tail(&mut progress, MAX_PROGRESS_LEN);
                (progress, progress_truncated)
            }
        };
        Self {
            tool_call_id: t.tool_call_id,
            name: t.name,
            state: t.state,
            summary: t.summary,
            args_json: t.args_json,
            output: t.output,
            diff: t.diff,
            progress,
            progress_truncated,
            progress_bytes_total: t.progress_bytes_total,
            progress_stream: t.progress_stream,
            metrics: t.metrics,
            failure: t.failure,
            permission: t.permission,
            view: t.view,
            exit_code: t.exit_code,
            exec_session_id: t.exec_session_id,
            completed_at_ms: t.completed_at_ms,
            stream_estimate: None,
        }
    }
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub block_id: String,
    pub block_order: u32,
    pub kind: TimelineBlockKind,
    pub state: TimelineBlockState,
    pub text: String,
    pub tool: Option<ToolCard>,
    /// TextDelta 的单调 fragment 计数（BlockCheckpoint 不重置）。
    pub(crate) last_fragment: u64,
    /// 渲染修订号：**只要该块的可见内容可能变化就自增**。
    ///
    /// 渲染缓存以 `(block_id, rev, width, …)` 为键——rev 未变即内容未变，
    /// 可直接复用上帧的 `Arc<[RenderLine]>`，不必重跑 markdown/syntect。
    /// 用显式计数而非内容哈希：哈希是 O(text)，而这里要的是 O(1)。
    pub(crate) rev: u64,
}

impl Block {
    /// 标记内容已变（任何可能影响渲染的写入之后调用）。
    pub(crate) fn touch(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Round {
    pub round_num: u32,
    pub sealed: bool,
    pub is_final: bool,
    pub blocks: Vec<Block>,
}

/// 思考聚合元数据（§4.6）：回合头显示 `思考 N 段/M 行`，B1 闭环的计数侧。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThinkingStats {
    /// reasoning 块数（「段」）。
    pub segments: u32,
    /// 各 reasoning 块正文的行数合计。
    pub lines: u64,
}

/// 9/26 P3：sealed 回合的 reasoning body 现在保留，供 thinking 历史展开；
/// 这里只重算聚合统计，不再清空正文。
///
/// 幂等：`TurnSealed`、分页重放（`Turn::from_wire`）、re-baseline
/// （`replace_from_page`）三条路都会走到；每次都从当前 blocks 重算，而不是累加。
pub(crate) fn discard_sealed_reasoning(turn: &mut Turn) {
    if !turn.sealed {
        return;
    }
    let mut segments = 0u32;
    let mut lines = 0u64;
    for round in &turn.rounds {
        for block in &round.blocks {
            if block.kind == TimelineBlockKind::Reasoning && !block.text.is_empty() {
                segments = segments.saturating_add(1);
                lines = lines.saturating_add(block.text.lines().count() as u64);
            }
        }
    }
    turn.thinking = ThinkingStats { segments, lines };
}

/// 单个回合：一次用户输入的全部模型输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub turn_id: String,
    /// 会话内的**全局回合序号**（后端 `TimelineTurn.turn_index`）——翻页游标用它。
    ///
    /// `turn_id` 当不了游标：它由 worker 计数器生成、**会复用**（后端
    /// `TimelineAppender::open_turn` 明确容忍原地 reopen，注释里记着实测的 `t14`
    /// 重启重号）。实时追加的回合不带序号（`None`），故取游标时要 `and_then`。
    pub turn_index: Option<u64>,
    /// 本回合的**权威源 fact 墙钟**（毫秒，来自 v2 信封的 `ts_ms`，beta-readiness
    /// W1/C3）。
    ///
    /// 权威墙钟来自 `SessionEvent::TurnStarted.started_at_ms` / `TurnSummary`，
    /// 由 reducer 在开回合时写入。
    ///
    /// `None` = **时间未知**（合成 ephemeral 事件按协议不带 `ts_ms`，历史快照也
    /// 不携带）。TUI 绝不补本地时钟——本地时钟会把「服务端时间」画成一个看起来
    /// 同样权威的值。
    pub started_at_ms: Option<u64>,
    pub user_text: String,
    pub state: TimelineTurnState,
    pub failure: Option<TimelineFailure>,
    /// 服务端已封口（`TurnSummary.terminal` 存在 = 终态已成立）。
    ///
    /// 不可用 `state != Running` 代替：后端判定「原地 reopen」用的**正是**
    /// 「回合是否已封口」。两者一旦分离（sealed 却仍 Running），用 state 推断
    /// 就会漏判——那正是本字段所修的那类错位。
    pub sealed: bool,
    /// T-06：该回合已被 offload —— 常驻内存里只剩「预览壳」：block 正文被截到
    /// 512 字符、`tool.output`/`tool.diff` 被清空（见 `qaqh-runtime/src/timeline.rs`
    /// 的 offload 路径）。**必须让用户看得见**，否则残缺内容会被当成完整回合
    /// ——与 B1「丢弃必须可见」同一设计原则。
    pub offloaded: bool,
    /// 思考聚合（§4.6，B1 载体）：seal 时统计并**丢弃 reasoning body**
    /// （D1 Codex 式：活动区 + Ctrl+T 回放替代 transcript 常驻）。
    pub thinking: ThinkingStats,
    pub rounds: Vec<Round>,
}

impl Turn {
}

impl TimelineModel {
}

/// 压缩**进行中**的瞬态镜像。
///
/// 三条口径要记住：
/// - `summary` 是**累计全文**快照而非增量（worker 桥接侧合并 chunk 后整帧重发），
///   所以按 `compact_id` 整块替换——丢一帧自愈，重复投递幂等。
/// - 持久分界是 [`CompactionMark`]（`PinnedCompactionChanged` 落锚）；这张卡只负责
///   「正在压」的可见性。
/// - RingingV3 的 `SessionEvent` 词表里没有压缩进度帧，模型层能力保留给执行会话/
///   手动压缩接线复用（生产路径当前无人调用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlightCompact {
    /// 权威 `compact_id`（三帧同源，用于幂等与串代丢弃）。
    pub compact_id: String,
    /// 参与压缩的回合数。
    pub turns_total: u32,
    /// 压缩后保留的回合数。
    pub turns_keeping: u32,
    /// 累计摘要全文（随 `CompactProgress` 整帧替换）。
    pub summary: String,
}

/// 一次上下文压缩在 transcript 里的分隔锚点。
///
/// 后端 `CompactionApplied`（beta-readiness W3/D10）是 **conversation** 频道事实，
/// 它说的是「服务端把截至某个 fact 的历史折进摘要」——transcript 侧没有对应的
/// timeline 条目，所以只能在事件到达的时刻就地打一个锚。
///
/// 锚用**回合身份**而不是下标：`cap_turns` 淘汰头部、`prepend_older` 前插历史都会
/// 让下标漂移，而身份不会。锚点回合被淘汰后，渲染侧把分隔条顶到窗口最前面
/// （与 webui 同一口径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionMark {
    /// 锚定在该回合**之后**（`None` = 当时窗口里还没有回合）。
    pub after_turn_id: Option<String>,
    /// 权威 `CompactionApplied.context_revision`（去重与诊断用）。
    pub context_revision: u64,
}

impl Turn {
    /// 该回合是否仍在跑（`sealed` 与 `state` 分离时的权威判据是 `state`）。
    pub fn is_streaming(&self) -> bool {
        self.state == TimelineTurnState::Running
    }
}

/// 单会话 transcript 模型。`version` 每次变更自增，用于渲染缓存。
#[derive(Debug, Clone, Default)]
pub struct TimelineModel {
    pub turns: Vec<Turn>,
    pub has_more: bool,
    pub total_turns: usize,
    /// 已从窗口头部丢弃的回合数（`cap_turns`）。
    ///
    /// 回合显示编号靠它保持稳定：编号 = `dropped_turns + idx + 1`。
    /// 若用裸下标，`cap_turns` 后所有编号集体前移 → 缓存键全失效。
    pub dropped_turns: usize,
    /// T-08：服务端的物化窗口**未覆盖到历史开头**——更早的回合存在（daemon
    /// 归档里），但当前没有深翻页接口能取到。与 `has_more` 分工明确：
    /// `has_more` = 「还能再往前翻一页（且那页非空）」，本字段 = 「翻到底了，
    /// 但历史并不止于此」。二者可以同时为真（窗口内还能翻，翻到头仍够不到开头）。
    pub truncated_before: bool,
    pub version: u64,
    /// 权威快照整体替换的代际；undo/compact/rebaseline 用它触发 terminal
    /// fullscreen transcript cache 的重建。
    pub rebaseline_epoch: u64,
    /// B1 可观测：事件引用的 block/tool 卡缺失被丢弃的次数（契约异常信号）。
    /// 设计内幂等丢弃不计入：旧 fragment_seq 重放、快照窗口外迟到条目。
    pub dropped_missing_block: u64,
    /// B1 可观测：事件引用的 turn 缺失被丢弃的次数（快照窗口外迟到条目，
    /// re-baseline 自愈；持续增长 = 契约破坏或窗口配置异常）。
    pub dropped_missing_turn: u64,
    /// W3/D10：本会话已发生的压缩分隔锚（见 [`CompactionMark`]）。
    pub compaction_marks: Vec<CompactionMark>,
    /// 正在进行的压缩（瞬态，见 [`InFlightCompact`]）；`None` = 没有在压。
    pub in_flight_compact: Option<InFlightCompact>,
}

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
                round.blocks.retain(|existing| existing.block_id != block_id);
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
        self.turns.sort_by_key(|turn| turn.turn_index.unwrap_or(u64::MAX));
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
                            if slot.as_deref().is_some_and(|value| value.starts_with(&marker)) {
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

/// 事件摄入结论（可观测：`Missing` 持续增长 = 快照窗口与事件流不同步）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// 已处理且模型有变化。
    Applied,
    /// 已处理但无变化（幂等重放 / 与 transcript 无关的事件）。
    Unchanged,
    /// 事件引用的回合/块不在窗口内（自愈靠重取快照，不计为错误）。
    Missing,
}

/// 首屏快照请求的回合窗口（与 `ApiCtx::BOOTSTRAP_TAIL_TURNS` 同一口径）。
///
/// 快照返回的回合数**等于**窗口上限时视为「可能还有更早的历史」（`has_more`），
/// 否则一定是到头了——这是唯一可靠的判据（`SessionSnapshot` 不带 `has_more`）。
const SESSION_TURN_WINDOW: u32 = 80;

/// `BlockKind` → 渲染类别；`None` = 该块不进 transcript。
///
/// `ToolResult` 是后端给模型上下文用的输出副本，权威输出已由 `ToolCallView.output`
/// 承载并在工具卡里渲染；再投影成助手正文会把同一输出画第二遍（与 GPUI
/// `BlockKind::ToolResult => return None` 同律）。
fn block_kind(kind: BlockKind) -> Option<TimelineBlockKind> {
    match kind {
        BlockKind::User | BlockKind::Answer => Some(TimelineBlockKind::Text),
        BlockKind::Reasoning => Some(TimelineBlockKind::Reasoning),
        BlockKind::ToolCall => Some(TimelineBlockKind::Tool),
        BlockKind::System => Some(TimelineBlockKind::Notice),
        BlockKind::ToolResult => None,
    }
}

/// 块在模型里的归属键。
///
/// 工具卡以 `tool_call_id` 为唯一键（`ToolCallView` 无 block_id 字段，跨页与事件
/// 归属都靠 call_id）；后端 ToolCall 行的 ULID `block_id` 仅作权威排序序号。其余块
/// 用内核 `block_id`。ToolCall 缺 call_id 属协议畸形 → `None`（fail-closed）。
fn model_block_id(block: &BlockView) -> Option<String> {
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
fn content_text(content: &ContentRef, cache: &HashMap<String, String>) -> String {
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
        ToolCallStatus::AwaitingInteraction | ToolCallStatus::Running | ToolCallStatus::Cancelling => {
            TimelineToolState::Running
        }
        // `yielded`（长驻命令把控制权交还模型）由 `tool_from_view` 单独判定，
        // 这里只映射普通成功。
        ToolCallStatus::Succeeded => TimelineToolState::Succeeded,
        ToolCallStatus::Failed | ToolCallStatus::Indeterminate => TimelineToolState::Failed,
        ToolCallStatus::Cancelled => TimelineToolState::Cancelled,
    }
}

/// `ToolCallView` → 工具卡（`view` 是富卡片的唯一来源，`ADR-0046`）。
fn tool_from_view(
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
fn terminal_state(terminal: &TurnTerminal) -> TimelineTurnState {
    match terminal {
        TurnTerminal::Completed => TimelineTurnState::Completed,
        TurnTerminal::Failed { .. } => TimelineTurnState::Failed,
        TurnTerminal::Cancelled { .. } | TurnTerminal::Interrupted { .. } => {
            TimelineTurnState::Cancelled
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::v3_fixtures as fx;

    fn empty_cache() -> HashMap<String, String> {
        HashMap::new()
    }

    /// **delta → final**：增量拼接后由 `BlockFinal` 整块覆盖并封口。
    ///
    /// 反证：把 `seal_block_text` 里的赋值去掉，第二条断言变红；把
    /// `append_stream_text` 的块查找去掉，第一条变红。
    #[test]
    fn streamed_answer_seals_with_authoritative_text() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(&fx::answer_delta("b1", "你"), &cache);
        model.apply_event(&fx::answer_delta("b1", "好"), &cache);
        let blocks = &model.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "你好");
        assert_eq!(blocks[0].kind, TimelineBlockKind::Text);

        model.apply_event(&fx::block_final("b1", "你好，世界"), &cache);
        let block = &model.turns[0].rounds[0].blocks[0];
        assert_eq!(block.text, "你好，世界", "定稿全文必须覆盖增量");
        assert_eq!(block.state, TimelineBlockState::Sealed);
    }

    /// **终态单调**：重复的 `TurnFinished` 幂等，且不允许回退。
    #[test]
    fn turn_terminal_is_monotonic_and_idempotent() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        let finished = fx::turn_finished("t1", TurnTerminal::Completed);
        assert_eq!(model.apply_event(&finished, &cache), ApplyOutcome::Applied);
        assert_eq!(
            model.apply_event(&finished, &cache),
            ApplyOutcome::Unchanged,
            "重复终态必须幂等"
        );
        let failed = fx::turn_finished(
            "t1",
            TurnTerminal::Failed {
                code: "boom".into(),
                message: "炸了".into(),
            },
        );
        model.apply_event(&failed, &cache);
        assert_eq!(
            model.turns[0].state,
            TimelineTurnState::Completed,
            "终态一旦成立不可回退"
        );
    }

    /// **块归位**：先到的增量落在最新回合，权威 `TimelineAppended` 到达后同 id
    /// 覆盖（不得复制、不得残留在旧回合）。
    #[test]
    fn timeline_appended_rehomes_streamed_block() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(&fx::answer_delta("b1", "半截"), &cache);
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(fx::answer_block("b1", "t1", 7, "权威全文")),
            },
            &cache,
        );
        let blocks = &model.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1, "同 id 不得复制");
        assert_eq!(blocks[0].text, "权威全文", "权威全文覆盖增量");
    }

    /// **用户块回填**：`Input` 块的正文进 `user_text`（吸顶 pin 与导出的依据）。
    #[test]
    fn user_block_fills_turn_text() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(fx::user_block("b0", "t1", 1, "跑一下测试")),
            },
            &cache,
        );
        assert_eq!(model.turns[0].user_text, "跑一下测试");
    }

    /// **缺回合**：窗口外的块事件计入 `Missing`（可观测），不 panic 不静默。
    #[test]
    fn late_block_for_unknown_turn_is_counted() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        let outcome = model.apply_event(&fx::answer_delta("b9", "迟到"), &cache);
        assert_eq!(outcome, ApplyOutcome::Missing);
        assert_eq!(model.dropped_missing_turn, 1);
    }

    /// **快照替换不回退**：内存已见终态、快照说还在跑 → 保留内存版本。
    #[test]
    fn stale_snapshot_cannot_rollback_terminal_state() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(
            &fx::turn_finished("t1", TurnTerminal::Completed),
            &cache,
        );
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, None)];
        model.replace_from_snapshot(&snapshot, &cache);
        assert_eq!(
            model.turns[0].state,
            TimelineTurnState::Completed,
            "快照比内存旧时不得把已封口回合退回 Running"
        );
    }

    /// **Blob 占位可见**：未取回的外置正文必须显式画占位，取回后回填。
    ///
    /// 反证：把 `content_text` 的 Blob 分支改成返回空串，第一条断言变红。
    #[test]
    fn blob_content_shows_placeholder_then_hydrates() {
        let mut model = TimelineModel::default();
        let cache = empty_cache();
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        let hash = crate::protocol::ContentHash::from_bytes([7u8; 32]);
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(BlockView {
                    content: ContentRef::Blob { hash, len: 42 },
                    ..fx::answer_block("b1", "t1", 1, "")
                }),
            },
            &cache,
        );
        let placeholder = model.turns[0].rounds[0].blocks[0].text.clone();
        assert!(placeholder.contains("正文待取回"), "占位必须可见：{placeholder}");

        assert!(model.hydrate_content(&hash.to_hex(), "真正的正文"));
        assert_eq!(model.turns[0].rounds[0].blocks[0].text, "真正的正文");
    }

    /// **窗口判据**：快照回合数达到窗口上限时 `has_more = true`。
    #[test]
    fn has_more_tracks_window_saturation() {
        let mut model = TimelineModel::default();
        let mut snapshot = fx::snapshot();
        snapshot.turns = (0..SESSION_TURN_WINDOW)
            .map(|index| fx::turn_summary(&format!("t{index}"), u64::from(index), None))
            .collect();
        model.replace_from_snapshot(&snapshot, &HashMap::new());
        assert!(model.has_more, "占满窗口说明可能还有更早历史");

        let mut short = fx::snapshot();
        short.turns = vec![fx::turn_summary("t1", 1, None)];
        short.tail_blocks = vec![fx::answer_block("b1", "t1", 1, "hi")];
        model.replace_from_snapshot(&short, &HashMap::new());
        assert!(!model.has_more, "不足一窗说明已到头");
    }

    /// **工具输出只渲染一次（事件路径守卫）**：单次工具调用的真实后端序列
    /// （declare → ToolCall 块 → Running → 输出增量 → 终态卡 → ToolResult 块）。
    ///
    /// 反证：把 `block_kind` 的 `ToolResult => None` 改回 `Text`，助手正文断言变红
    /// （输出第二遍）；把 `model_block_id` 对 ToolCall 改回 ULID，工具卡数断言变红
    /// （call_id 键与 ULID 键各一张卡，且 ULID 卡克隆后永远卡在 Running）。
    #[test]
    fn tool_output_renders_once_live() {
        use std::collections::HashSet;
        use crate::ui::v2::adapter::from_model_with_expanded_blocks;
        use crate::ui::v2::transcript::{render_transcript, BlockKind as RBlockKind};
        use crate::theme::{ColorSupport, Theme, ThemeKind};

        let mut model = TimelineModel::default();
        let cache = empty_cache();
        let out = "line-A\nline-B";
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(
            &SessionEvent::ToolCallUpdated {
                session_id: fx::session_id(),
                call: Box::new(fx::tool_view("call_1", "t1", "read", ToolCallStatus::Pending)),
            },
            &cache,
        );
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(fx::tool_block("block_tool_ulid", "t1", 2, "call_1")),
            },
            &cache,
        );
        model.apply_event(
            &SessionEvent::ToolCallUpdated {
                session_id: fx::session_id(),
                call: Box::new(fx::tool_view("call_1", "t1", "read", ToolCallStatus::Running)),
            },
            &cache,
        );
        model.apply_event(
            &SessionEvent::ToolOutputDelta {
                session_id: fx::session_id(),
                tool_call_id: fx::tool_call_id("call_1"),
                text: out.to_string(),
            },
            &cache,
        );
        let mut done = fx::tool_view("call_1", "t1", "read", ToolCallStatus::Succeeded);
        done.output = Some(ContentRef::Inline { text: out.to_string() });
        done.finished_at_ms = Some(2);
        model.apply_event(
            &SessionEvent::ToolCallUpdated { session_id: fx::session_id(), call: Box::new(done) },
            &cache,
        );
        let mut result_block =
            fx::text_block("block_result_ulid", "t1", 3, BlockKind::ToolResult, out);
        result_block.tool_call_id = Some(fx::tool_call_id("call_1"));
        model.apply_event(
            &SessionEvent::TimelineAppended {
                session_id: fx::session_id(),
                block: Box::new(result_block),
            },
            &cache,
        );
        model.apply_event(&fx::turn_finished("t1", TurnTerminal::Completed), &cache);

        // 模型里只有一张工具卡，且以 call_id 为键、已终态（无幽灵 Running 卡）。
        let blocks = &model.turns[0].rounds[0].blocks;
        let tool_blocks: Vec<_> = blocks
            .iter()
            .filter(|b| b.kind == TimelineBlockKind::Tool)
            .collect();
        assert_eq!(tool_blocks.len(), 1, "同一调用只应有一张工具卡");
        assert_eq!(tool_blocks[0].block_id, "call_1", "工具卡归属键必须是 call_id");
        assert_eq!(
            tool_blocks[0].tool.as_ref().unwrap().state,
            TimelineToolState::Succeeded,
            "唯一工具卡必须随终态卡更新，不得卡在 Running"
        );

        let projected =
            from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
        let tool_cards = projected
            .iter()
            .filter(|b| matches!(b.kind, RBlockKind::Tool(_)))
            .count();
        let assistant_with_output = projected
            .iter()
            .filter(|b| match &b.kind {
                RBlockKind::Assistant { text } => text.contains("line-A"),
                _ => false,
            })
            .count();
        assert_eq!(tool_cards, 1);
        assert_eq!(assistant_with_output, 0, "ToolResult 不得投影成助手正文");
        let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);
        let rendered = render_transcript(&projected, 80, &theme)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(rendered.matches("line-A").count(), 1, "同一输出只应出现一次");
    }

    /// **工具输出只渲染一次（快照路径守卫）**：快照同时带 ToolCall 块、ToolResult
    /// 块与权威工具视图时，ToolResult 不进 transcript，工具卡以 call_id 为键。
    ///
    /// 反证：把 `Block::from_view` 的 `block_kind(...)?` 改回直接映射，ToolResult
    /// 会落成助手正文块，`assistant_with_output` 断言变红。
    #[test]
    fn tool_output_renders_once_snapshot() {
        use std::collections::HashSet;
        use crate::ui::v2::adapter::from_model_with_expanded_blocks;
        use crate::ui::v2::transcript::BlockKind as RBlockKind;

        let out = "line-A\nline-B";
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, Some(TurnTerminal::Completed))];
        let mut result_block =
            fx::text_block("block_result_ulid", "t1", 2, BlockKind::ToolResult, out);
        result_block.tool_call_id = Some(fx::tool_call_id("call_1"));
        snapshot.tail_blocks = vec![
            fx::tool_block("block_tool_ulid", "t1", 1, "call_1"),
            result_block,
        ];
        let mut view = fx::tool_view("call_1", "t1", "read", ToolCallStatus::Succeeded);
        view.output = Some(ContentRef::Inline { text: out.to_string() });
        snapshot.tool_calls = vec![view];

        let mut model = TimelineModel::default();
        model.replace_from_snapshot(&snapshot, &empty_cache());
        let blocks = &model.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1, "ToolResult 块不得进模型");
        assert_eq!(blocks[0].block_id, "call_1");
        assert_eq!(blocks[0].kind, TimelineBlockKind::Tool);

        let projected =
            from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
        assert_eq!(
            projected
                .iter()
                .filter(|b| matches!(b.kind, RBlockKind::Tool(_)))
                .count(),
            1
        );
        assert_eq!(
            projected
                .iter()
                .filter(|b| match &b.kind {
                    RBlockKind::Assistant { text } => text.contains("line-A"),
                    _ => false,
                })
                .count(),
            0,
            "快照路径同样不得把 ToolResult 投影成助手正文"
        );
    }
}
