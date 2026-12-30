//! 语义化活体短词（独立子模块，为 `timeline.rs` 止血减重）。
//!
//! 原则：
//! - 绝不使用「正在生成…」「正在执行中」「正在做答」等机械占位词；
//! - 只消费后端下发的 `description` / `target_summary` 与 `ToolCatalog`，零前端 JSON 猜测。

use std::sync::OnceLock;
use std::time::Instant;

use qaqh_protocol::{BlockKind, ToolCallStatus, ToolCallView};

use crate::store::SessionStore;
use crate::tool_file_label;

const THINKING_PHRASES: &[&str] = &["梳理思路", "推演方案", "核对细节"];
const WAITING_PHRASES: &[&str] = &["构思下一步", "分析上下文", "组织思路"];

/// 4 秒温和轮换相位：只用墙钟取模，不额外持有状态或启动高频定时器。
fn phrase_slot(len: usize) -> usize {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let secs = EPOCH.get_or_init(Instant::now).elapsed().as_secs() as usize;
    (secs / 4) % len.max(1)
}

pub(crate) fn tool_description(tool: &ToolCallView) -> Option<&str> {
    tool.description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 当前工作轨迹的活体短词（用于 Shimmer 扫光，只消费后端字段与目录）。
pub(crate) fn live_work_phrase(store: &SessionStore) -> String {
    if let Some(stream) = store.arg_stream.last() {
        if let Some(desc) = stream
            .description
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return truncate_phrase(desc, 16);
        }
        let target = tool_file_label::streaming_title(
            stream.target_summary.as_deref(),
            &stream.target_files,
        );
        if let Some(verb) =
            tool_file_label::active_verb(store.tool_catalog.as_ref(), &stream.tool_name)
        {
            return match target {
                Some(target) => truncate_phrase(&format!("{verb} {target}"), 20),
                None => verb,
            };
        }
        return match target {
            Some(target) => truncate_phrase(&target, 20),
            None => "处理步骤".to_owned(),
        };
    }

    if let Some(tool) = store
        .tools
        .iter()
        .rev()
        .find(|t| is_live_tool_status(t.status))
    {
        if let Some(desc) = tool_description(tool) {
            return truncate_phrase(desc, 16);
        }
        if let Some(label) = tool_file_label::label(store.tool_catalog.as_ref(), tool) {
            return truncate_phrase(&label.title, 20);
        }
        if let Some(entry) = store
            .tool_catalog
            .as_ref()
            .and_then(|catalog| catalog.entry(&tool.tool_name))
        {
            return entry.label_active.clone();
        }
        return "处理步骤".to_owned();
    }

    if store
        .streaming
        .iter()
        .any(|(_, kind, text)| *kind == BlockKind::Reasoning && !text.trim().is_empty())
    {
        return THINKING_PHRASES[phrase_slot(THINKING_PHRASES.len())].to_owned();
    }

    WAITING_PHRASES[phrase_slot(WAITING_PHRASES.len())].to_owned()
}

/// 流式正文蓄力/缓冲期的活体短词（绝不出现「正在生成…」或「正在做答」）。
pub(crate) fn live_answer_phrase(raw: &str, visible: &str) -> &'static str {
    if has_unclosed_code_fence(raw) {
        return "编写代码";
    }
    if tail_looks_like_table(raw) {
        return "整理表格";
    }
    if visible.trim().is_empty() {
        return "组织答复";
    }
    if visible.len() < raw.len() {
        return "展开下文";
    }
    "构思下文"
}

fn is_live_tool_status(status: ToolCallStatus) -> bool {
    matches!(
        status,
        ToolCallStatus::Pending
            | ToolCallStatus::Running
            | ToolCallStatus::Cancelling
            | ToolCallStatus::AwaitingInteraction
    )
}

fn truncate_phrase(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    if trimmed.contains('\\') || trimmed.contains('/') {
        let keep = max_chars.saturating_sub(1);
        let mut out = String::from("…");
        out.extend(trimmed.chars().skip(count - keep));
        return out;
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn has_unclosed_code_fence(text: &str) -> bool {
    let mut in_fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let bytes = trimmed.as_bytes();
        if let Some((ch, len)) = in_fence {
            let count = bytes.iter().take_while(|&&b| b == ch).count();
            if count >= len
                && bytes[count..]
                    .iter()
                    .all(|&b| b == b' ' || b == b'\t' || b == b'\r')
            {
                in_fence = None;
            }
        } else if let Some(&ch) = bytes.first().filter(|&&b| b == b'`' || b == b'~') {
            let count = bytes.iter().take_while(|&&b| b == ch).count();
            if count >= 3 {
                in_fence = Some((ch, count));
            }
        }
    }
    in_fence.is_some()
}

fn tail_looks_like_table(text: &str) -> bool {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim_start().starts_with('|'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_answer_phrase_reflects_content_and_never_says_generating() {
        let p_init = live_answer_phrase("先", "");
        assert_eq!(p_init, "组织答复");
        let p_code = live_answer_phrase("看下这段代码：\n```rust\nfn main() {", "看下这段代码：\n");
        assert_eq!(p_code, "编写代码");
        let p_table = live_answer_phrase("| a | b |\n|---|---|\n| 1 |", "");
        assert_eq!(p_table, "整理表格");
        let p_buf = live_answer_phrase("第一段。\n\n第二段还在写", "第一段。\n\n");
        assert_eq!(p_buf, "展开下文");

        for phrase in [p_init, p_code, p_table, p_buf] {
            assert!(!phrase.contains("正在生成"));
            assert!(!phrase.contains("正在做答"));
        }
    }

    #[test]
    fn path_phrase_keeps_the_tail() {
        let phrase = truncate_phrase(r"已读取文件 D:\QAQHarness\core\src\artifact.rs", 20);
        assert!(phrase.starts_with('…'), "{phrase}");
        assert!(phrase.ends_with("artifact.rs"), "{phrase}");
        assert_eq!(phrase.chars().count(), 20);
    }
}
