//! handler — 三字段 str_replace 入口（`path` / `old_str` / `new_str`）。


use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::core::{
    ReplaceError, count_lf, render_ambiguous, render_not_found, render_success_snippet, run_replace,
};
use crate::file_mutate::{
    mutation_error, mutation_error_with_retryable, resolve_mutation_path,};
use crate::file_shared::{
    Ending, LineEndings, atomic_write, ending_at, normalize_newlines, raw_offset_for_lf_offset,
    unified_diff,
};
use crate::tool_api::{ToolCallContext, ToolExecutionError};

// Replace an exact string in a file.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditArgs {
    /// Target file
    #[serde(rename = "file_path", alias = "path", alias = "file")]
    pub path: String,
    /// Exact text to replace (must appear exactly once)
    #[serde(rename = "old_string", alias = "old_str")]
    pub old_str: String,
    /// Replacement text (must be different from old_string)
    #[serde(rename = "new_string", alias = "new_str")]
    pub new_str: String,
    /// Replace every occurrence (default false)
    #[serde(default)]
    pub replace_all: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditOutput {
    pub timeis: String,
    pub status: String,
    pub path: String,
    pub replaced: usize,
    pub lines: Vec<usize>,
    pub lines_added: u32,
    pub lines_removed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_changed_line: Option<u32>,
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) model_text: String,
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) diff: Option<String>,
}

pub struct EditTool {
    /// 会话私有文件运行时状态（账本 + 读缓存；P0-2 实例化）。
    pub files: crate::FileRuntime,
}

impl EditTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 `AsyncTool::run` 桥接）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: EditArgs,
    ) -> Result<EditOutput, ToolExecutionError> {
        let EditArgs {
            path: raw_path,
            old_str: old_arg,
            new_str: new_arg,
            replace_all,
        } = args;
        if old_arg.is_empty() {
            return Err(mutation_error(
                "parse_error",
                "edit: 'old_string' must be non-empty (use write to create a file)",
                Some("To create a new file, call write with the full content instead."),
                json!({}),
            ));
        }
        if old_arg == new_arg {
            return Err(mutation_error(
                "parse_error",
                "edit: 'old_string' and 'new_string' are identical",
                Some(
                    "No-op edit rejected: change 'new_string' to something different, or skip the call.",
                ),
                json!({}),
            ));
        }

        let path = resolve_mutation_path(ctx, &raw_path);
        // 写策略：拒绝符号链接（不替换链接、不穿透写）与设备/FIFO/目录。
        if let Err(guard) = crate::file_shared::ensure_writable_regular_target(&path) {
            let code = guard.code();
            let text = format!("[ERROR] edit {raw_path}\n  {code}: {}\n", guard.message());
            return Err(mutation_error(
                code,
                text,
                guard.hint().as_deref(),
                json!({}),
            ));
        }
        let raw = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(mutation_error(
                    "file_not_found",
                    format!("edit: {raw_path}: file not found (use write to create a new file)"),
                    Some(
                        "Verify the path against a directory listing; to create this file, call write with the full content.",
                    ),
                    json!({"path": &raw_path}),
                ));
            }
            Err(error) => {
                return Err(mutation_error(
                    "read_failed",
                    format!("edit: cannot read {raw_path}: {error}"),
                    Some(
                        "Check file permissions, or whether another process still holds the file.",
                    ),
                    json!({"path": &raw_path}),
                ));
            }
        };
        let raw = match String::from_utf8(raw) {
            Ok(raw) => raw,
            Err(_) => {
                return Err(mutation_error(
                    "not_utf8_text",
                    format!("edit: {raw_path} is not valid UTF-8 text (treated as binary)"),
                    Some(
                        "The file may use a legacy encoding (Windows-1252, Shift-JIS, GBK) or be binary; writing it back as text would corrupt it. Convert to UTF-8 or edit via exec.",
                    ),
                    json!({"path": &raw_path}),
                ));
            }
        };

        // LF 规范视图：匹配与行号都在该视图上算；写回把命中区间映射回原始字节，
        // 只对插入文本按命中行的行尾还原，文件其余字节原样保留。
        let (content, endings) = normalize_newlines(&raw);
        let (old, _) = normalize_newlines(&old_arg);
        let (new, _) = normalize_newlines(&new_arg);

        let outcome = match run_replace(&content, &old, &new, replace_all) {
            Ok(outcome) => outcome,
            Err(ReplaceError::NotFound { nearest }) => {
                let text = render_not_found(&raw_path, &old, nearest.as_ref());
                return Err(mutation_error_with_retryable(
                    "not_found",
                    text,
                    Some(true),
                    Some("Re-read the file and retry with the exact text."),
                    json!({
                        "timeis": crate::now_utc8(),
                        "status": "error",
                        "code": "not_found",
                        "path": &raw_path,
                        "closest_match": nearest.as_ref().map(|n| json!({
                            "lines": [n.start_line, n.end_line],
                            "similarity": n.score,
                            "text": n.text,
                        })),
                    }),
                ));
            }
            Err(ReplaceError::Ambiguous { total, occurrences }) => {
                let text = render_ambiguous(&raw_path, total, &occurrences);
                return Err(mutation_error_with_retryable(
                    "ambiguous_match",
                    text,
                    Some(true),
                    Some(&format!(
                        "Extend 'old_string' with surrounding lines to match exactly one, or set replace_all=true to replace all {total}."
                    )),
                    json!({
                        "timeis": crate::now_utc8(),
                        "status": "error",
                        "code": "ambiguous_match",
                        "path": &raw_path,
                        "match_count": total,
                        "occurrences": occurrences
                            .iter()
                            .map(|o| json!({
                                "line": o.line,
                                "context": o.context,
                            }))
                            .collect::<Vec<_>>(),
                    }),
                ));
            }
        };

        let write_content = splice_raw(&raw, &new, &outcome.matches, endings);
        if let Err(error) = atomic_write(&path, &write_content) {
            return Err(mutation_error(
                "write_failed",
                format!(
                    "edit: atomic write failed for {raw_path}: {error} — the file on disk was NOT modified"
                ),
                Some(
                    "No changes were written; resolve the issue (permissions, disk, file lock) and retry the edit.",
                ),
                json!({}),
            ));
        }
        // 台账 + 行号偏移链（delta=0 时 record_edit_with_shifts 内部跳过）。
        self.files.record_edit_with_shifts(&path, &write_content, &outcome.shifts);
        crate::journal::record_change(
            &ctx.session_id,
            "",
            "edit",
            &raw_path,
            "replace",
            Some(&raw),
            Some(&write_content),
            "ok",
        );

        // 模型面：单命中回执 + 编辑点内容锚片段（Claude Code「edited region」模式，
        // 沿用本项目 `L<n>: ` 约定与 read 同源）。diff 走展示面（with_diff），不进模型投影。
        let model_text = if outcome.replaced == 1 {
            let start = outcome.lines[0];
            let end = start + count_lf(&new);
            format!(
                "[OK] edit {raw_path}\n  replaced 1 occurrence (L{start}-L{end})\n  edited region:\n{}\n",
                render_success_snippet(&outcome.edited, start, &new)
            )
        } else {
            let shown = outcome
                .lines
                .iter()
                .take(5)
                .map(|line| format!("L{line}"))
                .collect::<Vec<_>>()
                .join(", ");
            let more = if outcome.lines.len() > 5 { ", …" } else { "" };
            format!(
                "[OK] edit {raw_path}\n  replaced {} occurrences ({shown}{more})\n",
                outcome.replaced
            )
        };
        let diff_text = unified_diff(&content, &outcome.edited, &raw_path);
        let has_diff = !diff_text.is_empty();
        let (lines_added, lines_removed, first_line) =
            crate::file_shared::diff_stats_between(&content, &outcome.edited);
        Ok(EditOutput {
            timeis: crate::now_utc8(),
            status: "ok".to_string(),
            path: raw_path,
            replaced: outcome.replaced,
            lines: outcome.lines,
            lines_added,
            lines_removed,
            first_changed_line: has_diff.then_some(first_line),
            model_text,
            diff: has_diff.then_some(diff_text),
        })
    }
}

/// 把 LF 视图上的命中区间映射回原始内容并替换；插入文本按命中行的行尾还原
/// （末行无行尾 → 文件首选行尾）。倒序替换，保证前面的偏移不受影响。
fn splice_raw(raw: &str, new_lf: &str, matches: &[(usize, usize)], endings: LineEndings) -> String {
    let mut out = raw.to_string();
    for &(start_lf, end_lf) in matches.iter().rev() {
        let (Some(start), Some(end)) = (
            raw_offset_for_lf_offset(raw, start_lf),
            raw_offset_for_lf_offset(raw, end_lf),
        ) else {
            continue;
        };
        let ending = ending_at(raw, start).unwrap_or(endings.preferred);
        let replacement = match ending {
            Ending::Lf => new_lf.to_string(),
            Ending::Crlf => new_lf.replace('\n', "\r\n"),
        };
        out.replace_range(start..end, &replacement);
    }
    out
}

/// Malformed-call 前置闸：保持 legacy `PARSE_ERROR` 形状（合法调用复用 typed 实现）。
fn legacy_parse_error(args: &Value) -> Option<crate::ToolResult> {
    let fail = |code: &str, message: String, hint: &str| {
        crate::ToolResult::error_data(code, message, false, Some(hint.to_string()), json!({}))
    };
    // 与 [`EditArgs`] 的 serde rename/alias 同源：canonical 是 Claude 标准拼写
    // （`file_path` / `old_string` / `new_string`），旧拼写（`path` / `old_str` /
    // `new_str`）照样认，否则这条兼容路径会比 typed 入口窄一档。
    let field = |primary: &str, alias: &str| {
        args.get(primary)
            .or_else(|| args.get(alias))
            .and_then(Value::as_str)
    };
    let Some(raw_path) = field("file_path", "path").filter(|path| !path.is_empty()) else {
        return Some(fail(
            "parse_error",
            "edit: missing 'file_path'".to_string(),
            "Supply the workspace-relative or absolute file path.",
        ));
    };
    let Some(old_arg) = field("old_string", "old_str") else {
        return Some(fail(
            "parse_error",
            "edit: missing 'old_string'".to_string(),
            "Provide the exact current text to replace; use read to obtain it.",
        ));
    };
    let Some(new_arg) = field("new_string", "new_str") else {
        return Some(fail(
            "parse_error",
            "edit: missing 'new_string'".to_string(),
            "Provide the replacement text.",
        ));
    };
    if old_arg.is_empty() {
        return Some(fail(
            "parse_error",
            "edit: 'old_string' must be non-empty (use write to create a file)".to_string(),
            "To create a new file, call write with the full content instead.",
        ));
    }
    if old_arg == new_arg {
        return Some(fail(
            "parse_error",
            "edit: 'old_string' and 'new_string' are identical".to_string(),
            "No-op edit rejected: change 'new_string' to something different, or skip the call.",
        ));
    }
    let _ = raw_path;
    None
}

#[cfg(test)]
pub(crate) fn exec_edit(args: &Value) -> crate::ToolResult {
    exec_edit_with(&crate::FileRuntime::default(), args)
}

#[cfg(test)]
pub(crate) fn exec_edit_with(files: &crate::FileRuntime, args: &Value) -> crate::ToolResult {
    let ctx = crate::file_mutate::test_tool_context_in(
        ".",
        "edit-compat",
        std::time::Duration::from_secs(60),
    );
    let typed: EditArgs = serde_json::from_value(args.clone()).expect("edit args decode");
    crate::support::test_wire::wire_of_with_display(
        || EditTool { files: files.clone() }.execute(&ctx, typed),
        |out| out.model_text.clone(),
        |out| {
            out.diff.clone().map(|diff| qaqh_types::ToolResultDisplay {
                summary: None,
                diff: Some(diff),
                files: Vec::new(),
                lines_added: None,
                lines_removed: None,
                header: None,
                body: None,
                outcome: None,
            })
        },
    )
}
