//! 流式逐帧匀速游标（Smooth Stream Cursor）。
//!
//! - 底层 `SessionStore.streaming` 无损累积原始 delta；
//! - UI 仅渲染到本游标已提交的 `committed_len` 前缀；
//! - 存在未显缓冲时由 16ms 帧定时器推进：每帧步长 `ceil(backlog × dt / CATCH_UP)`（至少 1 字符），
//!   积压小时近似按到达速度逐字出现，积压大时指数追赶，延迟上界约 `CATCH_UP`；
//! - Answer 走 Markdown，切点避开未成形前缀（半截围栏标记、裸行首标记、未配对行内反引号），
//!   回退后无进展超过 `STALL_RELEASE` 则放行，绝不假死；
//! - `BlockFinal` / `TimelineAppended` / `TurnFinished` 到达时瞬时放行 100%，零丢字零延迟。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use qaqh_protocol::{BlockId, BlockKind};

/// 游标推进帧间隔。
pub(crate) const TICK_INTERVAL: Duration = Duration::from_millis(16);
/// 追赶时间常数：积压约在该时长内排空。
const CATCH_UP: Duration = Duration::from_millis(120);
/// 切点被 Markdown 保护回退且无进展时，超过该时长强制放行。
const STALL_RELEASE: Duration = Duration::from_millis(360);
/// 折叠态思考流的最小刷新间隔（避免不可见内容驱动高频重绘）。
const COLLAPSED_REASONING_INTERVAL: Duration = Duration::from_millis(320);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaceDecision {
    /// 应触发一次 `cx.notify()`。
    CommitNow,
    /// 仅暂存，等待帧定时器推进游标。
    Defer,
}

#[derive(Clone, Debug)]
struct BlockPace {
    committed_len: usize,
    last_tick_at: Instant,
    last_commit_at: Instant,
    had_first_chunk: bool,
}

impl BlockPace {
    fn new(now: Instant) -> Self {
        Self {
            committed_len: 0,
            last_tick_at: now,
            last_commit_at: now,
            had_first_chunk: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct StreamPacer {
    blocks: HashMap<BlockId, BlockPace>,
    pub(crate) timer_armed: bool,
}

impl StreamPacer {
    /// 收到一条 `AnswerDelta`：仅登记；首个非空包触发一次轻量通知，游标由帧定时器推进。
    pub(crate) fn on_answer_delta(
        &mut self,
        block_id: &BlockId,
        raw: &str,
        now: Instant,
    ) -> PaceDecision {
        let entry = self
            .blocks
            .entry(block_id.clone())
            .or_insert_with(|| BlockPace::new(now));
        if !entry.had_first_chunk && !raw.trim().is_empty() {
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        PaceDecision::Defer
    }

    /// 收到一条 `ReasoningDelta`：折叠态极低频唤醒，展开态交给帧定时器匀速推进。
    pub(crate) fn on_reasoning_delta(
        &mut self,
        block_id: &BlockId,
        raw: &str,
        visible: bool,
        now: Instant,
    ) -> PaceDecision {
        let entry = self
            .blocks
            .entry(block_id.clone())
            .or_insert_with(|| BlockPace::new(now));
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
        if !entry.had_first_chunk && !raw.trim().is_empty() {
            entry.had_first_chunk = true;
            return PaceDecision::CommitNow;
        }
        PaceDecision::Defer
    }

    /// 帧定时器到点：逐块推进游标；返回 `(是否有提交, 是否仍需续订定时器)`。
    pub(crate) fn advance(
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
            let dt = now
                .saturating_duration_since(entry.last_tick_at)
                .min(CATCH_UP);
            entry.last_tick_at = now;
            let next = match kind {
                BlockKind::Answer | BlockKind::Reasoning => {
                    let candidate = smooth_next(raw, entry.committed_len, dt);
                    if matches!(kind, BlockKind::Answer) {
                        let safe = safe_cut(raw, candidate);
                        let stalled = now.saturating_duration_since(entry.last_commit_at)
                            >= STALL_RELEASE;
                        if safe > entry.committed_len || stalled {
                            if safe > entry.committed_len { safe } else { candidate }
                        } else {
                            entry.committed_len
                        }
                    } else {
                        candidate
                    }
                }
                _ => raw.len(),
            };
            if next > entry.committed_len {
                entry.committed_len = next;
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

/// 按积压量与帧间隔计算本帧游标位置（字符粒度）。
fn smooth_next(raw: &str, committed: usize, dt: Duration) -> usize {
    let start = clamp_char_boundary(raw, committed);
    let tail = &raw[start..];
    let backlog = tail.chars().count();
    if backlog == 0 {
        return raw.len();
    }
    let step = (backlog as u128 * dt.as_micros())
        .div_ceil(CATCH_UP.as_micros())
        .clamp(1, backlog as u128) as usize;
    tail.char_indices()
        .nth(step)
        .map_or(raw.len(), |(idx, _)| start + idx)
}

/// 把切点调整到 Markdown 成形边界：未成形前缀若其成形所需字符已在缓冲里则整体放出（向前延伸），
/// 否则回退到行首或反引号之前；绝不在未成形处停步等待定时器。
fn safe_cut(raw: &str, end: usize) -> usize {
    let mut end = end;
    loop {
        let head = &raw[..end];
        let line_start = head.rfind('\n').map_or(0, |i| i + 1);
        let line = &head[line_start..];
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            return end;
        }
        let rest = &raw[end..];
        let line_end = rest.find('\n').map(|i| end + i + 1);
        let hold_line = |line_end: Option<usize>| match line_end {
            Some(e) => Ok(e),
            None => Err(line_start),
        };
        let step = if let Some((ch, _)) = open_fence_state(&head[..line_start]) {
            if trimmed.bytes().all(|b| b == ch) {
                hold_line(line_end)
            } else {
                return end;
            }
        } else if is_unformed_line_prefix(trimmed) {
            if matches!(trimmed.as_bytes()[0], b'`' | b'~') {
                hold_line(line_end)
            } else {
                let line_rest = rest.split('\n').next().unwrap_or("");
                match line_rest
                    .char_indices()
                    .find(|(_, c)| !c.is_ascii_digit() && !"#-*>|+.".contains(*c))
                {
                    Some((i, c)) => Ok(end + i + c.len_utf8()),
                    None => Err(line_start),
                }
            }
        } else if trimmed.bytes().filter(|&b| b == b'`').count() % 2 == 1
            && let Some(pos) = line.rfind('`')
        {
            match rest.split('\n').next().and_then(|r| r.find('`')) {
                Some(i) => Ok(end + i + 1),
                None => Err(line_start + pos),
            }
        } else {
            return end;
        };
        match step {
            Ok(next) if next > end => end = next,
            Ok(_) => return end,
            Err(back) => return back,
        }
    }
}
fn is_unformed_line_prefix(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let first = bytes[0];
    if matches!(first, b'`' | b'~')
        && (bytes.iter().all(|&b| b == first) || parse_fence_opener(trimmed).is_some())
    {
        return true;
    }
    if bytes
        .iter()
        .all(|b| matches!(b, b'#' | b'-' | b'*' | b'>' | b'|' | b'+'))
    {
        return true;
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && (digits == bytes.len() || (digits + 1 == bytes.len() && bytes[digits] == b'.'))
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
#[cfg(test)]
mod tests {
    use super::*;

    fn bid(s: &str) -> BlockId {
        BlockId::new(s).expect("valid block id")
    }

    fn frame(n: u64) -> Duration {
        Duration::from_millis(16 * n)
    }

    fn streaming(id: &BlockId, raw: &str) -> Vec<(BlockId, BlockKind, String)> {
        vec![(id.clone(), BlockKind::Answer, raw.to_string())]
    }

    #[test]
    fn small_backlog_drains_over_several_frames_without_jumping() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-smooth");
        let t0 = Instant::now();
        let raw = "The quick brown fox jumps over the lazy dog again and again";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);

        let mut last = 0;
        let mut frames = 0;
        while pacer.has_pending(&id, raw.len()) {
            frames += 1;
            let (_, _) = pacer.advance(&s, t0 + frame(frames));
            let now_len = pacer.visible_slice(&id, raw).len();
            assert!(now_len >= last, "cursor must be monotonic");
            assert!(now_len - last < raw.len() / 2, "no single-frame jump");
            last = now_len;
            assert!(frames < 200, "must drain");
        }
        assert!(frames >= 4, "drains across multiple frames, got {frames}");
        assert_eq!(pacer.visible_slice(&id, raw), raw);
    }

    #[test]
    fn large_backlog_catches_up_within_bounded_latency() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-burst");
        let t0 = Instant::now();
        let raw = "字".repeat(600);
        let _ = pacer.on_answer_delta(&id, &raw, t0);
        let s = streaming(&id, &raw);
        let mut frames = 0;
        while pacer.has_pending(&id, raw.len()) {
            frames += 1;
            pacer.advance(&s, t0 + frame(frames));
            assert!(frames < 200);
        }
        assert!(frames <= 100, "catch-up bounded, got {frames} frames");
    }

    #[test]
    fn cursor_never_splits_utf8() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-utf8");
        let t0 = Instant::now();
        let raw = "正在分析核心模块😀重点排查";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        for n in 1..60 {
            pacer.advance(&s, t0 + frame(n));
            let _ = pacer.visible_slice(&id, raw);
        }
        assert_eq!(pacer.visible_slice(&id, raw), raw);
    }

    #[test]
    fn partial_fence_marker_is_held_back_until_stall_guard() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-fence");
        let t0 = Instant::now();
        let raw = "好的\n``";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        for n in 1..10 {
            pacer.advance(&s, t0 + frame(n));
        }
        assert_eq!(pacer.visible_slice(&id, raw), "好的\n");
        pacer.advance(&s, t0 + frame(10) + STALL_RELEASE);
        pacer.advance(&s, t0 + frame(11) + STALL_RELEASE);
        assert_eq!(pacer.visible_slice(&id, raw), raw);
    }

    #[test]
    fn unmatched_inline_backtick_is_not_revealed_early() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-inline");
        let t0 = Instant::now();
        let raw = "重点排查 `timeline";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        for n in 1..14 {
            pacer.advance(&s, t0 + frame(n));
        }
        assert_eq!(pacer.visible_slice(&id, raw), "重点排查 ");
    }

    #[test]
    fn bare_list_marker_waits_for_its_content() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-list");
        let t0 = Instant::now();
        let raw = "说明：\n-";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        for n in 1..14 {
            pacer.advance(&s, t0 + frame(n));
        }
        assert_eq!(pacer.visible_slice(&id, raw), "说明：\n");
    }

    #[test]
    fn buffered_inline_code_span_is_revealed_atomically_without_stalling() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-span");
        let t0 = Instant::now();
        let raw = "重点排查 `timeline` 模块，再看 `advance` 与 `visible_slice` 的配合。";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        let mut frames = 0;
        while pacer.has_pending(&id, raw.len()) {
            frames += 1;
            pacer.advance(&s, t0 + frame(frames));
            let seen = pacer.visible_slice(&id, raw);
            assert_eq!(seen.matches('`').count() % 2, 0, "half span: {seen:?}");
            assert!(frames < 40, "must not wait for the stall timer");
        }
    }

    #[test]
    fn buffered_fence_opener_and_list_marker_do_not_stall() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-struct");
        let t0 = Instant::now();
        let raw = "说明：\n- 第一项\n1. 第二项\n```rust\nlet a = 1;\n```\n完。";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        let s = streaming(&id, raw);
        let mut frames = 0;
        while pacer.has_pending(&id, raw.len()) {
            frames += 1;
            pacer.advance(&s, t0 + frame(frames));
            assert!(frames < 60, "stalled at {:?}", pacer.visible_slice(&id, raw));
        }
    }

    #[test]
    fn finish_releases_everything_instantly() {
        let mut pacer = StreamPacer::default();
        let id = bid("blk-final");
        let t0 = Instant::now();
        let raw = "尚未播完的尾巴";
        let _ = pacer.on_answer_delta(&id, raw, t0);
        assert_eq!(pacer.visible_slice(&id, raw), "");
        pacer.finish(&id);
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

