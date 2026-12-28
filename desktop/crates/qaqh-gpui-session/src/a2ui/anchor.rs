//! A2UI 正文内联引用锚点（`[[surface:<surfaceId>]]`）：
//! - 仅承载 `surface_id`，零 JSON、零前端解析负担；
//! - 跳过围栏代码块（``` / ~~~），防止示例代码被误识别；
//! - 已在正文中锚定认领的 surface 不再于时间线默认槽位重复渲染。

use std::collections::HashSet;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, WeakEntity, div, px, relative};
use qaqh_gpui_kit::kit::{RADIUS_CONTROL, card_padded, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{BlockKind, BlockView, ContentRef};

use crate::store::SessionStore;

const ANCHOR_PREFIX: &str = "[[surface:";
const ANCHOR_SUFFIX: &str = "]]";

/// 解析独占一行的 `[[surface:<id>]]` 锚点，返回合法的 `surface_id`。
pub(crate) fn parse_surface_anchor_line(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix(ANCHOR_PREFIX)?
        .strip_suffix(ANCHOR_SUFFIX)?;
    let id = inner.trim();
    if id.is_empty() || id.len() > 128 {
        return None;
    }
    id.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        .then_some(id)
}

/// 扫描所有正文回复块，收集已被 `[[surface:<id>]]` 锚点认领的 `surface_id`（跳过代码围栏）。
pub(crate) fn collect_anchored_surface_ids(entries: &[BlockView]) -> HashSet<String> {
    let mut ids = HashSet::new();
    for entry in entries {
        if entry.kind != BlockKind::Answer {
            continue;
        }
        let ContentRef::Inline { text } = &entry.content else {
            continue;
        };
        if !text.contains(ANCHOR_PREFIX) {
            continue;
        }
        let mut in_fence: Option<(char, usize)> = None;
        for line in text.lines() {
            if let Some((ch, len)) = in_fence {
                if is_fence_close(line, ch, len) {
                    in_fence = None;
                }
                continue;
            }
            if let Some(open) = fence_open(line) {
                in_fence = Some(open);
                continue;
            }
            if let Some(sid) = parse_surface_anchor_line(line) {
                ids.insert(sid.to_owned());
            }
        }
    }
    ids
}

/// 流式段内拆分：将一段含 `[[surface:...]]` 的 Markdown 片段切为纯正文与内联 Surface 锚点。
pub(crate) enum AnchorChunk<'a> {
    Prose(String),
    Surface(&'a str),
}

pub(crate) fn split_prose_and_anchors(source: &str) -> Vec<AnchorChunk<'_>> {
    let mut out = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut in_fence: Option<(char, usize)> = None;

    let flush = |prose: &mut Vec<&str>, out: &mut Vec<AnchorChunk<'_>>| {
        if prose.iter().any(|l| !l.trim().is_empty()) {
            out.push(AnchorChunk::Prose(prose.join("\n")));
        }
        prose.clear();
    };

    for line in source.lines() {
        if let Some((ch, len)) = in_fence {
            prose.push(line);
            if is_fence_close(line, ch, len) {
                in_fence = None;
            }
            continue;
        }
        if let Some(open) = fence_open(line) {
            in_fence = Some(open);
            prose.push(line);
            continue;
        }
        if let Some(sid) = parse_surface_anchor_line(line) {
            flush(&mut prose, &mut out);
            out.push(AnchorChunk::Surface(sid));
        } else {
            prose.push(line);
        }
    }
    flush(&mut prose, &mut out);
    out
}

/// 在 Markdown 正文栏内渲染单个 `[[surface:<id>]]` 锚点：已到达直接挂载真实组件，未到达先展示轻量骨架。
pub(crate) fn render_anchor_element(
    surface_id: &str,
    session: &WeakEntity<SessionStore>,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let rendered = session
        .upgrade()
        .and_then(|strong| super::host::render_surface_item(cx, &strong, surface_id, t));
    match rendered {
        Some(el) => el,
        None => card_padded(t)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .h(px(12.0))
                    .w(relative(0.35))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(soft(t.dim, 0.16)),
            )
            .child(
                div()
                    .h(px(10.0))
                    .w(relative(0.65))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(soft(t.dim, 0.10)),
            )
            .into_any_element(),
    }
}

fn fence_open(line: &str) -> Option<(char, usize)> {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return None;
    }
    let rest = line.trim_start_matches(' ');
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = rest.chars().take_while(|&c| c == first).count();
    (count >= 3).then_some((first, count))
}

fn is_fence_close(line: &str, ch: char, min_len: usize) -> bool {
    let leading = line.bytes().take_while(|&b| b == b' ').count();
    if leading > 3 {
        return false;
    }
    let rest = line.trim_start_matches(' ');
    let count = rest.chars().take_while(|&c| c == ch).count();
    count >= min_len && rest.chars().skip(count).all(|c| c == ' ' || c == '\t')
}

#[cfg(test)]
mod tests {
    use super::{AnchorChunk, parse_surface_anchor_line, split_prose_and_anchors};

    #[test]
    fn parses_standalone_anchor_and_rejects_invalid_forms() {
        assert_eq!(
            parse_surface_anchor_line("[[surface:build-summary]]"),
            Some("build-summary")
        );
        assert_eq!(
            parse_surface_anchor_line("  [[surface: dash_1.v2 ]]  "),
            Some("dash_1.v2")
        );
        assert_eq!(parse_surface_anchor_line("[[surface:]]"), None);
        assert_eq!(parse_surface_anchor_line("[[surface:bad id]]"), None);
        assert_eq!(parse_surface_anchor_line("inline [[surface:a]] text"), None);
        assert_eq!(parse_surface_anchor_line("[[surface:a/b]]"), None);
    }

    #[test]
    fn splits_anchors_outside_fences_and_ignores_code_examples() {
        let src = "前文\n\n[[surface:card-1]]\n\n```md\n[[surface:inside-code]]\n```\n\n后文";
        let chunks = split_prose_and_anchors(src);
        assert_eq!(chunks.len(), 3);
        assert!(matches!(&chunks[0], AnchorChunk::Prose(p) if p.contains("前文")));
        assert!(matches!(&chunks[1], AnchorChunk::Surface("card-1")));
        assert!(
            matches!(&chunks[2], AnchorChunk::Prose(p) if p.contains("inside-code") && p.contains("后文"))
        );
    }
}
