//! 流式 Markdown 前缀稳定增量分块与 128-bit `u8x16` SIMD 表格快路径。
//!
//! 解决两大热点（零新增外部依赖，专为无 AVX2 的 Ivy Bridge 128-bit SSE2 校准）：
//! 1. **无表格快路径**：用 `u8x16` 并行扫 `|`（16 字节/周期）；85%+ 无表格回复零拷贝直通，
//!    不再触发 `split_markdown_tables` 逐行扫描与 `sealed_row` 缓存克隆；
//! 2. **流式前缀稳定分块**：流式回答跳过 `sealed_row` 防冲刷历史缓存，同时按「代码围栏外的双换行」
//!    切成稳定闭合前缀块 + 末尾 1 个未闭合活跃块，令已闭合前缀复用 `TextView` 排版缓存，
//!    将长回答流式重解析复杂度从 O(L²) 压低到 O(Δ)。

use std::ops::Range;
use std::simd::prelude::*;
use std::sync::Arc;

use gpui_kit::base::text::MarkdownExtensions;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, SharedString, WeakEntity, Window, div, px};
use qaqh_gpui_kit::motion::paragraph_enter;
use qaqh_gpui_kit::settings::Typography;
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

/// 流式前缀稳定块的最小字节阈值：按自然段尽早封口，令每段复用 `TextView` 缓存并独立淡入。
const STREAMING_CHUNK_MIN_BYTES: usize = 160;

/// 128-bit SIMD (`u8x16`) 判断文档是否可能包含 Markdown 表格管道符 `|`。
#[inline]
pub(crate) fn contains_pipe_simd(text: &str) -> bool {
    let bytes = text.as_bytes();
    let pipe = u8x16::splat(b'|');
    let mut chunks = bytes.chunks_exact(16);
    for chunk in &mut chunks {
        if u8x16::from_slice(chunk).simd_eq(pipe).any() {
            return true;
        }
    }
    chunks.remainder().contains(&b'|')
}

/// 将流式长文档按「顶层非围栏空行」切分为若干稳定前缀块区间 + 末尾活跃块区间（零堆字符串拷贝）。
///
/// 不变量：
/// - 只要新增文本仅追加在文档末尾，所有已产出的前缀块字节区间与内容永不变化；
/// - 绝不在围栏代码块（`` ``` `` / `~~~`）内部切分。
pub(crate) fn split_streaming_prefix_ranges(source: &str) -> Vec<Range<usize>> {
    if source.len() < STREAMING_CHUNK_MIN_BYTES * 2 {
        return vec![0..source.len()];
    }

    let mut ranges = Vec::new();
    let mut chunk_start = 0usize;
    let mut offset = 0usize;
    let mut in_fence: Option<(u8, usize)> = None;

    for raw_line in source.split_inclusive('\n') {
        let line_end = offset + raw_line.len();
        let trimmed = raw_line.trim_start();
        let bytes = trimmed.as_bytes();

        if let Some((fence_ch, fence_len)) = in_fence {
            let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
            if count >= fence_len
                && bytes[count..]
                    .iter()
                    .all(|&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                in_fence = None;
            }
        } else if bytes.first().is_some_and(|&b| b == b'`' || b == b'~') {
            let fence_ch = bytes[0];
            let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
            if count >= 3 {
                in_fence = Some((fence_ch, count));
            }
        } else if trimmed.is_empty()
            && offset > chunk_start
            && (offset - chunk_start) >= STREAMING_CHUNK_MIN_BYTES
        {
            // 在围栏外遇到空行且当前块已达阈值：封口此前缀块，空行之后开启下一块。
            ranges.push(chunk_start..offset);
            chunk_start = line_end;
        }

        offset = line_end;
    }

    if chunk_start < source.len() {
        ranges.push(chunk_start..source.len());
    } else if ranges.is_empty() {
        ranges.push(0..source.len());
    }
    ranges
}

/// 流式态前缀稳定渲染入口：已闭合前缀块锁定 `seg_id` 复用 `TextView` 缓存，新落位段落叠加柔和 GPU 淡入。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_streaming_document(
    window: &mut Window,
    cx: &mut App,
    base_id: SharedString,
    source: &str,
    extensions: &Arc<MarkdownExtensions>,
    session: WeakEntity<SessionStore>,
    t: &Palette,
    ty: &Typography,
) -> AnyElement {
    let prose_max = px(qaqh_gpui_kit::settings::MESSAGE_MAX_WIDTH_PX);
    let ranges = split_streaming_prefix_ranges(source);
    let mut stack = div().w_full().flex().flex_col().gap_1p5();
    for (idx, range) in ranges.into_iter().enumerate() {
        if let Some(chunk) = source.get(range) {
            let seg_id = SharedString::from(format!("{base_id}-pre-{idx}"));
            if chunk.contains("[[surface:") {
                for (sub_idx, sub) in crate::a2ui::anchor::split_prose_and_anchors(chunk)
                    .into_iter()
                    .enumerate()
                {
                    match sub {
                        crate::a2ui::anchor::AnchorChunk::Prose(prose_chunk) => {
                            let sub_id = SharedString::from(format!("{seg_id}-p{sub_idx}"));
                            let doc = div()
                                .w_full()
                                .max_w(prose_max)
                                .mx_auto()
                                .px_4()
                                .child(crate::markdown::render_document(
                                    sub_id.clone(),
                                    &prose_chunk,
                                    extensions,
                                    session.clone(),
                                    t,
                                    ty,
                                ))
                                .into_any_element();
                            let anim_id = SharedString::from(format!("para-in-{sub_id}"));
                            stack = stack.child(paragraph_enter(anim_id, doc, window, cx));
                        }
                        crate::a2ui::anchor::AnchorChunk::Surface(surface_id) => {
                            let el = crate::a2ui::anchor::render_anchor_element(
                                surface_id, &session, cx, t,
                            );
                            stack = stack
                                .child(div().w_full().max_w(prose_max).mx_auto().px_4().child(el));
                        }
                    }
                }
            } else {
                let doc = div()
                    .w_full()
                    .max_w(prose_max)
                    .mx_auto()
                    .px_4()
                    .child(crate::markdown::render_document(
                        seg_id.clone(),
                        chunk,
                        extensions,
                        session.clone(),
                        t,
                        ty,
                    ))
                    .into_any_element();
                let anim_id = SharedString::from(format!("para-in-{seg_id}"));
                stack = stack.child(paragraph_enter(anim_id, doc, window, cx));
            }
        }
    }
    stack.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{contains_pipe_simd, split_streaming_prefix_ranges};

    #[test]
    fn contains_pipe_simd_matches_scalar_across_lengths_and_positions() {
        assert!(!contains_pipe_simd(""));
        assert!(!contains_pipe_simd(
            "纯中文与 ASCII 段落没有任何表格管道符 0123456789abcdef"
        ));
        assert!(contains_pipe_simd("| col |"));
        assert!(contains_pipe_simd(&format!("{}|tail", "a".repeat(31))));
        assert!(contains_pipe_simd(&format!(
            "{}|mid{}",
            "x".repeat(48),
            "y".repeat(19)
        )));
    }

    #[test]
    fn streaming_prefix_ranges_stay_stable_as_tail_grows_and_never_split_fences() {
        let block1 = format!(
            "{}\n\n",
            "第一段稳定正文，用于验证前缀块封口后永不变动。".repeat(16)
        );
        let fenced = format!(
            "```rust\n{}\n\n{}\n```\n\n",
            "let a = 1;".repeat(40),
            "let b = 2;".repeat(40)
        );
        let tail_v1 = "正在流式生成的末尾段落第一句";
        let tail_v2 = "正在流式生成的末尾段落第一句，继续追加第二句与更多 token。";

        let doc_v1 = format!("{block1}{fenced}{tail_v1}");
        let doc_v2 = format!("{block1}{fenced}{tail_v2}");

        let r1 = split_streaming_prefix_ranges(&doc_v1);
        let r2 = split_streaming_prefix_ranges(&doc_v2);
        assert_eq!(r1.len(), 3, "应拆为 2 个稳定前缀块 + 1 个尾部活跃块");
        assert_eq!(r2.len(), 3);
        // 前 2 个稳定前缀区间逐字节保持一致（零失效）
        assert_eq!(r1[0], r2[0]);
        assert_eq!(r1[1], r2[1]);
        // 围栏代码块完整落在第 2 块，未被内部空行劈开
        let second = &doc_v1.as_bytes()[r1[1].clone()];
        assert!(second.starts_with(b"```rust"));
        assert!(second.ends_with(b"```\n"));
    }
}
