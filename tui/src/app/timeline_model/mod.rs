//! transcript reducer：权威 `SessionEvent` 的唯一消费者（对照 winui
//! `block_transcript.rs` 的语义，修正为幂等可重放）。
//!
//! 快照（`SessionSnapshot` / `TranscriptPage`）整体替换模型；事件帧按单流 `seq`
//! 单调送达（`qaqh-client` 保证尾追顺序），但 reducer 本身必须对重复应用幂等
//! ——undo 后的重取、断点续传的回放都可能造成重复条目。
//! 事件摄入在 [`events`]，快照与历史页在 [`snapshot`]。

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

impl Turn {}

impl TimelineModel {}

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

mod events;
mod snapshot;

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
        model.apply_event(&fx::turn_finished("t1", TurnTerminal::Completed), &cache);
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
        assert!(
            placeholder.contains("正文待取回"),
            "占位必须可见：{placeholder}"
        );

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
        use crate::theme::{ColorSupport, Theme, ThemeKind};
        use crate::ui::v2::adapter::from_model_with_expanded_blocks;
        use crate::ui::v2::transcript::{BlockKind as RBlockKind, render_transcript};
        use std::collections::HashSet;

        let mut model = TimelineModel::default();
        let cache = empty_cache();
        let out = "line-A\nline-B";
        model.apply_event(&fx::turn_started("t1", 1), &cache);
        model.apply_event(
            &SessionEvent::ToolCallUpdated {
                session_id: fx::session_id(),
                call: Box::new(fx::tool_view(
                    "call_1",
                    "t1",
                    "read",
                    ToolCallStatus::Pending,
                )),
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
                call: Box::new(fx::tool_view(
                    "call_1",
                    "t1",
                    "read",
                    ToolCallStatus::Running,
                )),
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
        done.output = Some(ContentRef::Inline {
            text: out.to_string(),
        });
        done.finished_at_ms = Some(2);
        model.apply_event(
            &SessionEvent::ToolCallUpdated {
                session_id: fx::session_id(),
                call: Box::new(done),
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
        assert_eq!(
            tool_blocks[0].block_id, "call_1",
            "工具卡归属键必须是 call_id"
        );
        assert_eq!(
            tool_blocks[0].tool.as_ref().unwrap().state,
            TimelineToolState::Succeeded,
            "唯一工具卡必须随终态卡更新，不得卡在 Running"
        );

        let projected = from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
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
        assert_eq!(
            rendered.matches("line-A").count(),
            1,
            "同一输出只应出现一次"
        );
    }

    /// **工具输出只渲染一次（快照路径守卫）**：快照同时带 ToolCall 块、ToolResult
    /// 块与权威工具视图时，ToolResult 不进 transcript，工具卡以 call_id 为键。
    ///
    /// 反证：把 `Block::from_view` 的 `block_kind(...)?` 改回直接映射，ToolResult
    /// 会落成助手正文块，`assistant_with_output` 断言变红。
    #[test]
    fn tool_output_renders_once_snapshot() {
        use crate::ui::v2::adapter::from_model_with_expanded_blocks;
        use crate::ui::v2::transcript::BlockKind as RBlockKind;
        use std::collections::HashSet;

        let out = "line-A\nline-B";
        let mut snapshot = fx::snapshot();
        snapshot.turns = vec![fx::turn_summary("t1", 1, Some(TurnTerminal::Completed))];
        snapshot.tail_blocks = vec![fx::tool_block("block_tool_ulid", "t1", 1, "call_1")];
        let mut view = fx::tool_view("call_1", "t1", "read", ToolCallStatus::Succeeded);
        view.output = Some(ContentRef::Inline {
            text: out.to_string(),
        });
        snapshot.tool_calls = vec![view];

        let mut model = TimelineModel::default();
        model.replace_from_snapshot(&snapshot, &empty_cache());
        let blocks = &model.turns[0].rounds[0].blocks;
        assert_eq!(blocks.len(), 1, "ToolResult 块不得进模型");
        assert_eq!(blocks[0].block_id, "call_1");
        assert_eq!(blocks[0].kind, TimelineBlockKind::Tool);

        let projected = from_model_with_expanded_blocks(&model, &HashSet::new(), &HashSet::new());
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
