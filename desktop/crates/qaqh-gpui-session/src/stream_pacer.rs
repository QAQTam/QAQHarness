//! 流式段落级发布门控（Block-Committed Stream Pacer）。
//!
//! 解决逐 token 触发整窗 `cx.notify()` 导致的 Markdown 行尾抖动、行内胶囊闪烁与 CPU 浪费：
//! - 底层 `SessionStore.streaming` 照常无损累积原始 delta；
//! - UI 仅渲染到本门控已提交的 `committed_len` 前缀；
//! - 遇到语义边界（空行分段、完整列表/标题行、闭合代码围栏、句末标点）立即整段释放，
//!   长无换行文本则按 180ms 兜底节拍平滑推进，绝不假死；
//! - `BlockFinal` / `TimelineAppended` / `TurnFinished` 到达时瞬时放行 100%，零丢字零延迟。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use qaqh_protocol::{BlockId, BlockKind};

/// 兜底节拍上限：超过该间隔且有缓冲文本即推进一次，避免慢速模型或长句产生卡顿感。
pub(crate) const FALLBACK_FLUSH_INTERVAL: Duration = Duration::from_millis(180);
/// 代码围栏内攒多行成批释放的兜底节拍。
const FENCE_FLUSH_INTERVAL: Duration = Duration::from_millis(200);
/// 折叠态思考流的最小刷新间隔（避免不可见内容驱动高频重绘）。
const COLLAPSED_REASONING_INTERVAL: Duration = Duration::from_millis(320);
/// 单行换行触发提前提交的最小缓冲字节数（覆盖中英文列表项、标题与短句行）。
const LINE_COMMIT_MIN_BYTES: usize = 48;
/// 句末标点触发提前提交的最小缓冲字节数。
const SENTENCE_COMMIT_MIN_BYTES: usize = 96;
/// 代码块内多行批提交的最小缓冲字节数。
const FENCE_BATCH_MIN_BYTES: usize = 160;
/// 兜底节拍推进时的最小字节数；超时更久（2× 间隔）则任意非空尾都放行。
const FALLBACK_MIN_BYTES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaceDecision {
    /// 已推进可见游标，调用方应触发一次 `cx.notify()`。
    CommitNow,
    /// 暂存于原始缓冲，等待下一个语义边界或 180ms 兜底定时器。
    Defer,
}

#[derive(Clone, Debug)]
struct BlockPace {
    committed_len: usize,
    last_commit_at: Instant,
    had_first_chunk: bool,
}

#[derive(Default)]
pub(crate) struct StreamPacer {
    blocks: HashMap<BlockId, BlockPace>,
    pub(crate) timer_armed: bool,
}

impl StreamPacer {
    /// 收到一条 `AnswerDelta`：决定立即按语义块放行还是暂存等待。
    pub(crate) fn on_answer_delta(
        &mut self,
        block_id: &BlockId,
        raw: &str,
        now: Instant,
    ) -> PaceDecision {
        let entry = self.blocks.entry(block_id.clone()).or_insert(BlockPace {
            committed_len: 0,
            last_commit_at: now,
            had_first_chunk: false,
        });
        let elapsed = now.saturating_duration_since(entry.last_commit_at);
        if let Some(next_len) =
            find_answer_commit_boundary(raw, entry.committed_len, elapsed, false)
        {
            entry.committed_len = next_len;
            entry.last_commit_at = now;
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        // 首包到达但尚未凑齐首段：触发一次轻量通知，让「组织答复」活体短词立即可见。
        if !entry.had_first_chunk && !raw.trim().is_empty() {
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        PaceDecision::Defer
    }

    /// 收到一条 `ReasoningDelta`：折叠态极低频唤醒，展开态按段/节拍平滑推进。
    pub(crate) fn on_reasoning_delta(
        &mut self,
        block_id: &BlockId,
        raw: &str,
        visible: bool,
        now: Instant,
    ) -> PaceDecision {
        let entry = self.blocks.entry(block_id.clone()).or_insert(BlockPace {
            committed_len: 0,
            last_commit_at: now,
            had_first_chunk: false,
        });
        if !visible {
            if !entry.had_first_chunk && !raw.trim().is_empty() {
                entry.had_first_chunk = true;
                entry.committed_len = raw.len();
                entry.last_commit_at = now;
                return PaceDecision::CommitNow;
            }
            if now.saturating_duration_since(entry.last_commit_at) >= COLLAPSED_REASONING_INTERVAL {
                entry.committed_len = raw.len();
                entry.last_commit_at = now;
                return PaceDecision::CommitNow;
            }
            return PaceDecision::Defer;
        }
        let elapsed = now.saturating_duration_since(entry.last_commit_at);
        if let Some(next_len) =
            find_reasoning_commit_boundary(raw, entry.committed_len, elapsed, false)
        {
            entry.committed_len = next_len;
            entry.last_commit_at = now;
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        if !entry.had_first_chunk && !raw.trim().is_empty() {
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        PaceDecision::Defer
    }

    /// 兜底定时器到点：推进所有存在未提交尾部的流式块；返回 `(是否有提交, 是否仍需续订定时器)`。
    pub(crate) fn flush_due(
        &mut self,
        streaming: &[(BlockId, BlockKind, String)],
        now: Instant,
    ) -> (bool, bool) {
        let mut committed_any = false;
        let mut still_pending = false;
        for (block_id, kind, raw) in streaming {
            let Some(entry) = self.blocks.get_mut(block_id) else {
                continue;
            };
            if entry.committed_len >= raw.len() {
                continue;
            }
            let elapsed = now.saturating_duration_since(entry.last_commit_at);
            let next_len = match kind {
                BlockKind::Answer => {
                    find_answer_commit_boundary(raw, entry.committed_len, elapsed, true)
                }
                BlockKind::Reasoning => {
                    find_reasoning_commit_boundary(raw, entry.committed_len, elapsed, true)
                }
                _ => Some(raw.len()),
            };
            if let Some(next_len) = next_len
                && next_len > entry.committed_len
            {
                entry.committed_len = next_len;
                entry.last_commit_at = now;
                committed_any = true;
            }
            if entry.committed_len < raw.len() {
                still_pending = true;
            }
        }
        (committed_any, still_pending)
    }

    /// 返回该流式块当前应当渲染给用户的稳定前缀切片（绝不切在 UTF-8 字符中间）。
    pub(crate) fn visible_slice<'a>(&self, block_id: &BlockId, raw: &'a str) -> &'a str {
        let Some(entry) = self.blocks.get(block_id) else {
            return raw;
        };
        let end = clamp_char_boundary(raw, entry.committed_len);
        &raw[..end]
    }

    /// 该块是否仍有已收未显的缓冲尾。
    pub(crate) fn has_pending(&self, block_id: &BlockId, raw_len: usize) -> bool {
        self.blocks
            .get(block_id)
            .is_some_and(|entry| entry.committed_len < raw_len)
    }

    /// 块封口或落库时立即清掉门控记录。
    pub(crate) fn finish(&mut self, block_id: &BlockId) {
        self.blocks.remove(block_id);
    }

    pub(crate) fn clear(&mut self) {
        self.blocks.clear();
        self.timer_armed = false;
    }
}

/// 计算 `Answer` 流的下一次提交位置。
fn find_answer_commit_boundary(
    raw: &str,
    committed: usize,
    elapsed: Duration,
    from_timer: bool,
) -> Option<usize> {
    let start = clamp_char_boundary(raw, committed);
    if start >= raw.len() {
        return None;
    }
    let tail = &raw[start..];
    let in_fence = open_fence_state(&raw[..start]);

    if let Some(fence) = in_fence {
        // 代码围栏内：若围栏闭合立即整块提交；否则攒够多行或超时按行边界释放。
        if let Some(close_end) = find_closing_fence_end(tail, fence) {
            return Some(start + close_end);
        }
        let newlines = tail.as_bytes().iter().filter(|&&b| b == b'\n').count();
        if newlines >= 3 || (newlines >= 1 && tail.len() >= FENCE_BATCH_MIN_BYTES) {
            if let Some(nl) = tail.rfind('\n') {
                return Some(start + nl + 1);
            }
        }
        if elapsed >= FENCE_FLUSH_INTERVAL {
            if let Some(nl) = tail.rfind('\n') {
                return Some(start + nl + 1);
            }
            if from_timer && elapsed >= FENCE_FLUSH_INTERVAL * 2 {
                return Some(raw.len());
            }
        }
        return None;
    }

    // 围栏外：若缓冲里开启了代码围栏但尚未闭合，只把围栏之前的安全正文先放出去，
    // 代码块留待成行或闭合再释放，避免半截 ``` 触发 Markdown 错乱。
    if let Some(fence_pos) = find_opening_fence_start(tail) {
        if fence_pos > 0 {
            return Some(start + fence_pos);
        }
        // tail 本身就以开围栏起步：等它攒出几行或闭合。
        let fence_after = &tail[fence_pos..];
        let after_header = fence_after.find('\n').map(|i| i + 1);
        if let Some(body_start) = after_header {
            let body = &fence_after[body_start..];
            if let Some(fence) = parse_fence_opener(fence_after)
                && let Some(close_end) = find_closing_fence_end(body, fence)
            {
                return Some(start + fence_pos + body_start + close_end);
            }
            let body_lines = body.as_bytes().iter().filter(|&&b| b == b'\n').count();
            if body_lines >= 3 || (elapsed >= FENCE_FLUSH_INTERVAL && body_lines >= 1) {
                if let Some(nl) = body.rfind('\n') {
                    return Some(start + fence_pos + body_start + nl + 1);
                }
            }
        }
        if from_timer && elapsed >= FENCE_FLUSH_INTERVAL * 2 {
            return Some(raw.len());
        }
        return None;
    }

    // 1. 段落边界（\n\n）：最理想的整段释放时机。
    if let Some(para) = tail.rfind("\n\n") {
        let end = start + para + 2;
        if end > start {
            return Some(end);
        }
    }

    // 2. 完整换行（标题 / 列表项 / 表格行 / 达到最小字节的行）。
    if let Some(nl) = tail.rfind('\n') {
        let prefix = &tail[..nl];
        let trimmed = prefix.trim_start();
        let structural = trimmed.starts_with('#')
            || trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("> ")
            || trimmed.starts_with('|')
            || looks_like_ordered_list(trimmed);
        if tail.len() >= LINE_COMMIT_MIN_BYTES || structural {
            return Some(start + nl + 1);
        }
    }

    // 3. 长段落句末标点：不等整段憋完，按完整句子自然推进。
    if tail.len() >= SENTENCE_COMMIT_MIN_BYTES
        && let Some(rel) = last_sentence_end(tail)
    {
        return Some(start + rel);
    }

    // 4. 兜底节拍：超过 180ms 按干净边界推进；超过 2× 间隔且由定时器触发则全量放行。
    if elapsed >= FALLBACK_FLUSH_INTERVAL {
        if from_timer && elapsed >= FALLBACK_FLUSH_INTERVAL * 2 {
            return Some(raw.len());
        }
        if tail.len() >= FALLBACK_MIN_BYTES {
            let cut = clean_fallback_cut(tail);
            if cut > 0 {
                return Some(start + cut);
            }
            return Some(raw.len());
        }
    }

    None
}

fn find_reasoning_commit_boundary(
    raw: &str,
    committed: usize,
    elapsed: Duration,
    from_timer: bool,
) -> Option<usize> {
    let start = clamp_char_boundary(raw, committed);
    if start >= raw.len() {
        return None;
    }
    let tail = &raw[start..];
    if let Some(para) = tail.rfind("\n\n") {
        return Some(start + para + 2);
    }
    if elapsed >= FALLBACK_FLUSH_INTERVAL {
        if from_timer && elapsed >= FALLBACK_FLUSH_INTERVAL * 2 {
            return Some(raw.len());
        }
        if let Some(nl) = tail.rfind('\n')
            && nl > 0
        {
            return Some(start + nl + 1);
        }
        if tail.len() >= 32 {
            return Some(start + clean_fallback_cut(tail).max(tail.len()));
        }
    }
    None
}

fn clamp_char_boundary(text: &str, idx: usize) -> usize {
    let mut end = idx.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn open_fence_state(prefix: &str) -> Option<(u8, usize)> {
    let mut in_fence: Option<(u8, usize)> = None;
    for line in prefix.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some((ch, len)) = in_fence {
            if is_fence_closer(trimmed, ch, len) {
                in_fence = None;
            }
        } else if let Some(opened) = parse_fence_opener(trimmed) {
            in_fence = Some(opened);
        }
    }
    in_fence
}

fn parse_fence_opener(trimmed: &str) -> Option<(u8, usize)> {
    let bytes = trimmed.as_bytes();
    let &ch = bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == ch).count();
    (count >= 3).then_some((ch, count))
}

fn is_fence_closer(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let bytes = trimmed.as_bytes();
    let count = bytes.iter().take_while(|&&b| b == ch).count();
    count >= min_len
        && bytes[count..]
            .iter()
            .all(|&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

fn find_opening_fence_start(tail: &str) -> Option<usize> {
    let mut offset = 0usize;
    for line in tail.split_inclusive('\n') {
        if parse_fence_opener(line.trim_start()).is_some() {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

fn find_closing_fence_end(tail: &str, (ch, len): (u8, usize)) -> Option<usize> {
    let mut offset = 0usize;
    for line in tail.split_inclusive('\n') {
        let line_end = offset + line.len();
        if line.ends_with('\n') && is_fence_closer(line.trim_start(), ch, len) {
            return Some(line_end);
        }
        offset = line_end;
    }
    None
}

fn looks_like_ordered_list(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

fn last_sentence_end(tail: &str) -> Option<usize> {
    let mut last: Option<usize> = None;
    for (idx, ch) in tail.char_indices() {
        let end = idx + ch.len_utf8();
        if matches!(ch, '。' | '！' | '？' | '；') {
            last = Some(end);
        } else if matches!(ch, '.' | '!' | '?')
            && tail[end..].starts_with(|c: char| c.is_whitespace())
        {
            last = Some(end);
        }
    }
    last
}

/// 兜底推进时尽量落到标点/空格/换行上，避免把英文单词或行内代码劈成两半。
fn clean_fallback_cut(tail: &str) -> usize {
    if let Some(sent) = last_sentence_end(tail) {
        return sent;
    }
    // 避免切断未闭合的行内反引号 `` `code ``
    let backticks = tail.bytes().filter(|&b| b == b'`').count();
    let search_slice = if backticks % 2 == 1 {
        tail.rfind('`').map(|pos| &tail[..pos]).unwrap_or(tail)
    } else {
        tail
    };
    for (idx, ch) in search_slice.char_indices().rev() {
        let end = idx + ch.len_utf8();
        if matches!(ch, '，' | '、' | '：' | ',' | ':' | ' ' | '\n') && end >= 8 {
            return end;
        }
    }
    search_slice.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bid(s: &str) -> BlockId {
        BlockId::new(s).expect("valid block id")
    }

    #[test]
    fn defers_small_tokens_and_commits_on_paragraph_boundary() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-1");
        let t0 = Instant::now();

        // 首个极短 token：唤醒一次活体短词，但可见正文仍为空（不逐字抖动）
        assert_eq!(
            pacer.on_answer_delta(&id, "我先", t0),
            PaceDecision::CommitNow
        );
        assert_eq!(pacer.visible_slice(&id, "我先"), "");

        // 连续小增量在阈值内被合并暂存，零多余重绘
        assert_eq!(
            pacer.on_answer_delta(&id, "我先检查一下代码", t0 + Duration::from_millis(20)),
            PaceDecision::Defer
        );
        assert_eq!(pacer.visible_slice(&id, "我先检查一下代码"), "");

        // 到达段落空行：整段一次性释放
        let para = "我先检查一下代码结构。\n\n下一段起头";
        assert_eq!(
            pacer.on_answer_delta(&id, para, t0 + Duration::from_millis(40)),
            PaceDecision::CommitNow
        );
        assert_eq!(pacer.visible_slice(&id, para), "我先检查一下代码结构。\n\n");
        assert!(pacer.has_pending(&id, para.len()));
    }

    #[test]
    fn batches_fenced_code_lines_and_releases_on_close() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-code");
        let t0 = Instant::now();

        let partial = "```rust\nlet a = 1;\n";
        assert_eq!(
            pacer.on_answer_delta(&id, partial, t0),
            PaceDecision::CommitNow
        );
        assert_eq!(pacer.visible_slice(&id, partial), "");

        let two_lines = "```rust\nlet a = 1;\nlet b = 2;\n";
        assert_eq!(
            pacer.on_answer_delta(&id, two_lines, t0 + Duration::from_millis(30)),
            PaceDecision::Defer
        );

        let closed = "```rust\nlet a = 1;\nlet b = 2;\n```\n";
        assert_eq!(
            pacer.on_answer_delta(&id, closed, t0 + Duration::from_millis(60)),
            PaceDecision::CommitNow
        );
        assert_eq!(pacer.visible_slice(&id, closed), closed);
    }

    #[test]
    fn fallback_timer_flushes_pending_tail_without_splitting_inline_code() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-slow");
        let t0 = Instant::now();

        let raw = "正在分析核心模块，重点排查 `timeline";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let streaming = vec![(id.clone(), BlockKind::Answer, raw.to_string())];

        // 180ms 兜底：切在未闭合反引号之前，不把半截 `timeline 放出去闪胶囊
        let (committed, still_pending) = pacer.flush_due(
            &streaming,
            t0 + FALLBACK_FLUSH_INTERVAL + Duration::from_millis(5),
        );
        assert!(committed);
        assert!(still_pending);
        assert_eq!(pacer.visible_slice(&id, raw), "正在分析核心模块，重点排查 ");

        // 2× 超时兜底：剩余全部放行
        let (committed2, still_pending2) = pacer.flush_due(
            &streaming,
            t0 + FALLBACK_FLUSH_INTERVAL * 3 + Duration::from_millis(10),
        );
        assert!(committed2);
        assert!(!still_pending2);
        assert_eq!(pacer.visible_slice(&id, raw), raw);
    }

    #[test]
    fn collapsed_reasoning_throttles_redraws() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-think");
        let t0 = Instant::now();

        assert_eq!(
            pacer.on_reasoning_delta(&id, "先想一下", false, t0),
            PaceDecision::CommitNow
        );
        assert_eq!(
            pacer.on_reasoning_delta(&id, "先想一下细节", false, t0 + Duration::from_millis(50)),
            PaceDecision::Defer
        );
        assert_eq!(
            pacer.on_reasoning_delta(
                &id,
                "先想一下细节再动手",
                false,
                t0 + Duration::from_millis(350)
            ),
            PaceDecision::CommitNow
        );
    }
}
