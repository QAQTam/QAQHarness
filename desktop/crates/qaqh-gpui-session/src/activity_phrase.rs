//! 语义化活体短词与统一工具归类摘要（独立子模块，为 `timeline.rs` 止血减重）。
//!
//! 原则：
//! - 绝不使用「正在生成…」「正在执行中」「正在做答」等机械占位词；
//! - 用 2~6 字动词短语 + GPU Shimmer 扫光向用户传达引擎正在积极工作；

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

/// 从未闭合的工具参数流 JSON 中提前嗅探 `"description": "..."` 字段。
pub(crate) fn extract_streaming_description(raw: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        return value
            .get("description")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
    }
    let key_idx = raw.find("\"description\"")?;
    let after_key = &raw[key_idx + "\"description\"".len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = after_key[colon_idx + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let bytes = after_colon.as_bytes();
    let mut i = 1usize;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            let quoted = &after_colon[..=i];
            return serde_json::from_str::<String>(quoted)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        i += 1;
    }
    None
}

/// 当前工作轨迹的活体短词（2~8 字动词短语，用于 Shimmer 扫光，绝不出现「正在执行中」）。
pub(crate) fn live_work_phrase(store: &SessionStore) -> String {
    if let Some(stream) = store.arg_stream.last() {
        if let Some(desc) = extract_streaming_description(&stream.text) {
            return truncate_phrase(&desc, 16);
        }
        if let Some(file) = stream.target_files.first().and_then(|p| basename(p)) {
            let verb = tool_file_label::active_verb(store.tool_catalog.as_ref(), &stream.tool_name)
                .unwrap_or_else(|| "改写".to_string());
            return format!("{verb} {file}");
        }
        if let Some(entry) = store
            .tool_catalog
            .as_ref()
            .and_then(|catalog| catalog.entry(&stream.tool_name))
        {
            return entry.label_active.clone();
        }
        return live_tool_name_phrase(&stream.tool_name, None);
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
        if let Some(entry) = store
            .tool_catalog
            .as_ref()
            .and_then(|catalog| catalog.entry(&tool.tool_name))
        {
            let args_text = tool.args.as_ref().map(|c| store.content_text(c));
            if let Some(file) = args_text
                .as_deref()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .and_then(|v| first_path_basename(Some(&v)))
            {
                return format!("{} {file}", entry.label_active);
            }
            return entry.label_active.clone();
        }
        let args_text = tool.args.as_ref().map(|c| store.content_text(c));
        return live_tool_name_phrase(&tool.tool_name, args_text.as_deref());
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

fn live_tool_name_phrase(name: &str, args_json: Option<&str>) -> String {
    let parsed: Option<serde_json::Value> = args_json.and_then(|s| serde_json::from_str(s).ok());
    match name {
        "run_code" => "执行脚本".to_owned(),
        "exec_command" => {
            if let Some(cmd) = parsed
                .as_ref()
                .and_then(|v| v.get("cmd").and_then(serde_json::Value::as_str))
            {
                let lower = cmd.to_ascii_lowercase();
                if lower.contains("test") || lower.contains("clippy") || lower.contains("check") {
                    return "验证构建".to_owned();
                }
                if lower.contains("git ") {
                    return "检查仓库".to_owned();
                }
            }
            "运行命令".to_owned()
        }
        "read" | "read_image" => {
            if let Some(file) = first_path_basename(parsed.as_ref()) {
                return format!("翻阅 {file}");
            }
            "翻阅文件".to_owned()
        }
        "edit" | "apply_patch" | "write" | "copy_range" => {
            if let Some(file) = first_path_basename(parsed.as_ref()) {
                return format!("改写 {file}");
            }
            "改写代码".to_owned()
        }
        "delete" => "清理文件".to_owned(),
        "glob" | "grep" | "search" | "tool_search" => "检索代码".to_owned(),
        "web_fetch" => "查阅网页".to_owned(),
        "todo" | "todo_write" | "todo_create" | "todo_update" | "todo_list" => {
            "同步进度".to_owned()
        }
        "ask" => "等待确认".to_owned(),
        "handoff" => "整理交接".to_owned(),
        other if other.starts_with("spawn_") || other.ends_with("_teammate") => {
            "协同处理".to_owned()
        }
        other if other.starts_with("mcp_") => "调用扩展".to_owned(),
        _ => "处理步骤".to_owned(),
    }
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

fn first_path_basename(args: Option<&serde_json::Value>) -> Option<String> {
    let obj = args?.as_object()?;
    for key in [
        "path",
        "file_path",
        "target_file",
        "file",
        "target_path",
        "source_path",
    ] {
        if let Some(raw) = obj.get(key).and_then(serde_json::Value::as_str)
            && let Some(name) = basename(raw)
        {
            return Some(name);
        }
    }
    None
}

fn basename(raw: &str) -> Option<String> {
    tool_file_label::basename(raw)
}

fn truncate_phrase(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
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
    fn live_tool_phrases_use_vivid_short_verbs_and_filenames() {
        assert_eq!(live_tool_name_phrase("run_code", None), "执行脚本");
        assert_eq!(
            live_tool_name_phrase("exec_command", Some(r#"{"cmd":"cargo test -p qaqh"}"#)),
            "验证构建"
        );
        assert_eq!(
            live_tool_name_phrase("read", Some(r#"{"path":"src/timeline.rs"}"#)),
            "翻阅 timeline.rs"
        );
        assert_eq!(
            live_tool_name_phrase("edit", Some(r#"{"path":"src/reducer.rs"}"#)),
            "改写 reducer.rs"
        );
    }
}
