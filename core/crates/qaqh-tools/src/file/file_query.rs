
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::file_shared::{LineIndex, content_hash, is_binary_read_error, normalize_newlines};
use crate::file::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    /// File path.
    #[serde(default, alias = "file_path")]
    pub path: String,
    /// 1-based start line.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::file::tool_api::lenient::opt_u64"
    )]
    pub start_line: Option<u64>,
    /// Inclusive end line.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::file::tool_api::lenient::opt_u64"
    )]
    pub end_line: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]

pub struct ReadArgs {
    /// Batch of 1-8 read requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests: Option<Vec<ReadRequest>>,
    /// Single-file path.
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "file_path")]
    pub path: Option<String>,
    /// 1-based start line.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::file::tool_api::lenient::opt_u64"
    )]
    pub start_line: Option<u64>,
    /// Inclusive end line.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::file::tool_api::lenient::opt_u64"
    )]
    pub end_line: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReadFileMetadata {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<usize>,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrected: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_lines: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_offset: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReadOutput {
    pub files: Vec<ReadFileMetadata>,
    #[serde(skip, default)]
    #[schemars(skip)]
    pub(crate) body: String,
}

struct ReadPart {
    metadata: ReadFileMetadata,
    body: String,
}

pub struct ReadTool {

    pub files: crate::file::FileRuntime,
}

impl ReadTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ReadArgs,
    ) -> Result<ReadOutput, ToolExecutionError> {
        let requests = args.requests.unwrap_or_else(|| {
            vec![ReadRequest {
                path: args.path.unwrap_or_default(),
                start_line: args.start_line,
                end_line: args.end_line,
            }]
        });
        if requests.is_empty() || requests.len() > 8 {
            return Err(read_error(
                "invalid_request_count",
                "read accepts between 1 and 8 file requests",
                Some("Split the read into multiple calls."),
                json!({"max_requests": 8}),
            ));
        }

        let is_batch = requests.len() > 1;
        let sep_chars = 7usize; // "\n\n---\n\n"
        let mut remaining_chars = crate::file::file_shared::READ_MAX_CHARS;
        let mut files = Vec::with_capacity(requests.len());
        let mut bodies = Vec::with_capacity(requests.len());
        for (idx, request) in requests.iter().enumerate() {
            let sep = if idx > 0 { sep_chars } else { 0 };
            if is_batch && remaining_chars <= sep + 200 {
                let path = resolve_read_path(ctx, &request.path);
                let display_path = if request.path.is_empty() {
                    path.clone()
                } else {
                    request.path.clone()
                };
                let start = request.start_line.unwrap_or(1).max(1);
                bodies.push(format!(
                    "[skipped due to batch budget; call read(path=\"{display_path}\", start_line={start}) to read]"
                ));
                files.push(ReadFileMetadata {
                    path,
                    start_line: Some(start as usize),
                    end_line: Some(0),
                    total_lines: None,
                    hash: String::new(),
                    truncated: Some(true),
                    continuation: Some(json!({
                        "path": display_path,
                        "start_line": start,
                    })),
                    corrected: None,
                    original_lines: None,
                    line_offset: None,
                });
                remaining_chars = 0;
                continue;
            }
            let budget_chars = if is_batch {
                remaining_chars.saturating_sub(sep)
            } else {
                crate::file::file_shared::READ_MAX_CHARS
            };
            let part = read_one(ctx, &self.files, request, budget_chars)?;
            let used = part.body.chars().count() + sep;
            remaining_chars = remaining_chars.saturating_sub(used);
            files.push(part.metadata);
            bodies.push(part.body);
        }
        Ok(ReadOutput {
            files,
            body: bodies.join("\n\n---\n\n"),
        })
    }

}

#[allow(clippy::result_large_err)]
fn read_one(
    ctx: &ToolCallContext,
    files: &crate::file::FileRuntime,
    request: &ReadRequest,
    max_model_chars: usize,
) -> Result<ReadPart, ToolExecutionError> {
    const MAX_LINES: usize = crate::file::file_shared::READ_MAX_LINES;

    let path = resolve_read_path(ctx, &request.path);
    if path.is_empty() {
        return Err(read_error(
            "tool_error",
            "read: path is required",
            None,
            json!({}),
        ));
    }
    if Path::new(&path).is_dir() {
        return Err(read_error(
            "is_directory",
            format!("'{path}' is a directory"),
            Some(
                "Use exec command \"rg --files\" (or \"ls -la\" / \"dir /b\" on cmd) to list directory contents.",
            ),
            json!({"path": path}),
        ));
    }
    if let Err(guard) = crate::file::file_shared::ensure_readable_regular_file(&path) {
        let code = guard.code();
        let message = guard.message();
        let hint = guard.hint();
        return Err(read_error(code, message, hint.as_deref(), json!({})));
    }
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.is_file()
        && meta.len() > crate::file::file_shared::READ_MAX_BYTES
    {
        return Err(read_error(
            "file_too_large",
            format!(
                "'{path}' is {} bytes (read limit {} bytes)",
                meta.len(),
                crate::file::file_shared::READ_MAX_BYTES
            ),
            Some("Use exec (rg/sed/head) to inspect large files."),
            json!({
                "path": path,
                "size": meta.len(),
                "max_bytes": crate::file::file_shared::READ_MAX_BYTES
            }),
        ));
    }

    let mut start = request
        .start_line
        .map(|value| value as usize)
        .map(|value| if value == 0 { 1 } else { value });
    let mut end = request
        .end_line
        .map(|value| value as usize)
        .map(|value| if value == 0 { 1 } else { value });
    if let (Some(start), Some(end)) = (start, end)
        && end < start
    {
        return Err(read_error(
            "tool_error",
            "end_line must be greater than or equal to start_line",
            None,
            json!({}),
        ));
    }

    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if is_binary_read_error(&error.to_string()) => {
            return Err(read_error(
                "binary_file",
                format!("'{path}' is binary and cannot be read as text"),
                Some("Use exec for a binary-aware inspection."),
                json!({"path": path}),
            ));
        }
        Err(error) => {
            return Err(read_error(
                "not_found",
                format!("cannot read '{path}': {error}"),
                Some("Verify the path, then retry read."),
                json!({"path": path}),
            ));
        }
    };
    let (content, _endings) = normalize_newlines(&raw);
    let hash = content_hash(&content);
    let index = LineIndex::new(&content);
    let lines = index.lines();
    let total_lines = index.line_count();

    let mut corrected: Option<(usize, usize)> = None;
    let mut offset: Option<i64> = None;
    if let (Some(s), Some(e)) = (start, end)
        && let (Some((s2, ds)), Some((e2, de))) = (
            files.correct_line(&path, s),
            files.correct_line(&path, e),
        )
        && (s2 != s || e2 != e)
        && ds == de
    {
        corrected = Some((s, e));
        offset = Some(ds);
        start = Some(s2);
        end = Some(e2);
    }

    const CONTINUATION_RESERVE_CHARS: usize = 160;
    let first = start.unwrap_or(1).saturating_sub(1);
    if first > total_lines {
        return Err(read_error(
            "line_out_of_range",
            format!("requested lines are outside '{path}' ({total_lines} total lines)"),
            Some("Use the total_lines value and retry."),
            json!({"path": path, "total_lines": total_lines, "hash": hash}),
        ));
    }
    let requested_end = end.unwrap_or(total_lines).min(total_lines);
    let max_end = first.saturating_add(MAX_LINES).min(requested_end);
    let body_limit = max_model_chars.saturating_sub(CONTINUATION_RESERVE_CHARS);
    let mut any_line_truncated = false;
    let mut rendered_lines = Vec::new();
    let mut acc_chars = 0usize;
    let mut end_index = first;
    for (offset, line) in lines[first..max_end].iter().enumerate() {
        let n = first + offset + 1;
        let (rendered, line_cut) = if line.chars().count() > crate::file::READ_MAX_LINE_CHARS {
            let cut = line
                .char_indices()
                .nth(crate::file::READ_MAX_LINE_CHARS)
                .map(|(idx, _)| idx)
                .unwrap_or(line.len());
            (
                format!(
                    "L{n}: {}…[line truncated, {} chars total]",
                    line.get(..cut).unwrap_or_default(),
                    line.chars().count()
                ),
                true,
            )
        } else {
            (format!("L{n}: {line}"), false)
        };
        let sep = usize::from(!rendered_lines.is_empty());
        let next_chars = acc_chars + sep + rendered.chars().count();
        if !rendered_lines.is_empty() && next_chars > body_limit {
            break;
        }
        if line_cut {
            any_line_truncated = true;
        }
        rendered_lines.push(rendered);
        acc_chars = next_chars;
        end_index = first + offset + 1;
    }
    let truncated_by_budget = end_index < requested_end;
    let mut body = if let (Some((os, oe)), Some(delta)) = (corrected, offset) {
        let mut header = format!(
            "[lines shifted {delta:+} after edit: L{os}-L{oe} -> L{}-L{end_index}]\n",
            first + 1
        );
        header.push_str(&rendered_lines.join("\n"));
        header
    } else {
        rendered_lines.join("\n")
    };
    if truncated_by_budget {
        let display_path = if request.path.is_empty() {
            path.as_str()
        } else {
            request.path.as_str()
        };
        body.push_str(&format!(
            "\n[truncated at line {end_index}/{total_lines}; call read(path=\"{display_path}\", start_line={}) to continue]",
            end_index + 1
        ));
    }
    let truncated = end_index < total_lines || any_line_truncated;
    let mut metadata = ReadFileMetadata {
        path,
        start_line: Some(first + 1),
        end_line: Some(end_index),
        total_lines: Some(total_lines),
        hash,
        truncated: Some(truncated),
        continuation: None,
        corrected: None,
        original_lines: None,
        line_offset: None,
    };
    if truncated {
        let mut continuation = serde_json::to_value(request).unwrap_or_else(|_| json!({}));
        continuation["start_line"] = json!(end_index + 1);
        continuation["end_line"] = Value::Null;
        metadata.continuation = Some(continuation);
    }
    if let (Some((os, oe)), Some(delta)) = (corrected, offset) {
        metadata.corrected = Some(true);
        metadata.original_lines = Some(vec![os, oe]);
        metadata.line_offset = Some(delta);
    }
    files.record_read(&metadata.path, &content, total_lines);
    Ok(ReadPart { metadata, body })
}

fn resolve_read_path(ctx: &ToolCallContext, raw_path: &str) -> String {
    if raw_path.is_empty() {
        return String::new();
    }
    let path = Path::new(raw_path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else if ctx.workspace_root.as_os_str().is_empty() {
        PathBuf::from(raw_path)
    } else {
        ctx.workspace_root.join(path)
    };
    crate::file::permission::normalize_lexically(&joined)
        .to_string_lossy()
        .to_string()
}

fn read_error(
    code: &str,
    message: impl Into<String>,
    hint: Option<&str>,
    details: Value,
) -> ToolExecutionError {
    let mut error = ToolError::new(ToolErrorKind::Execution, message);
    error.code = ToolErrorCode::parse_or_builtin(code, ToolErrorKind::Execution);
    if let Some(hint) = hint {
        error = error.with_hint(hint);
    }
    error.details = Some(details);
    ToolExecutionError::Recoverable(error)
}

#[cfg(test)]
pub(crate) fn exec_read(args: &Value) -> crate::file::support::test_wire::TestToolResult {
    exec_read_with(&crate::file::FileRuntime::default(), args)
}

#[cfg(test)]
pub(crate) fn exec_read_with(files: &crate::file::FileRuntime, args: &Value) -> crate::file::support::test_wire::TestToolResult {
    let ctx = crate::file::file_mutate::test_tool_context_in(".", "read-compat", std::time::Duration::from_secs(60));

    let typed: ReadArgs = match serde_json::from_value(args.clone()) {
        Ok(typed) => typed,
        Err(error) => {
            return crate::file::support::test_wire::TestToolResult {
                payload: crate::file::ToolOutputPayload::error_with(
                    "invalid_arguments",
                    error.to_string(),
                    false,
                    None,
                ),
                output: serde_json::Value::Null,
                details: serde_json::Value::Null,
            };
        }
    };
    let files = files.clone();
    crate::file::support::test_wire::wire_of_with_diff(
        || ReadTool { files }.execute(&ctx, typed),
        |out| out.body.clone(),

        |_| None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_style_file_path_is_accepted_without_touching_the_schema() {
        let single: ReadArgs = serde_json::from_value(serde_json::json!({ "file_path": "a.rs" }))
            .expect("top-level file_path");
        assert_eq!(single.path.as_deref(), Some("a.rs"));

        let batched: ReadArgs = serde_json::from_value(serde_json::json!({
            "requests": [{ "file_path": "b.rs", "start_line": 3 }]
        }))
        .expect("per-request file_path");
        assert_eq!(batched.requests.unwrap()[0].path, "b.rs");

        for schema in [
            crate::file::tool_api::schema::schema_of::<ReadArgs>(),
            crate::file::tool_api::schema::schema_of::<ReadRequest>(),
        ] {
            assert!(
                schema["properties"].get("file_path").is_none(),
                "alias 不得出现在模型面 schema: {schema}"
            );
            assert_eq!(schema["additionalProperties"], false);
        }
    }

    #[test]
    fn read_directory_is_an_explicit_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.path().join("b.md"), "# hi\n").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();

        let result = exec_read(&serde_json::json!({
            "path": dir.path().to_string_lossy(),
        }));

        assert!(!result.is_success());
        assert_eq!(result.payload.error.as_ref().unwrap().code, "is_directory");
    }

    #[test]
    fn read_range_is_contiguous_and_numbered() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x.txt"), "one\ntwo\nthree\n").unwrap();

        let result = exec_read(&serde_json::json!({
            "path": dir.path().join("x.txt").to_string_lossy(),
            "start_line": 2,
            "end_line": 3,
        }));

        assert!(
            result.is_success(),
            "range read should succeed: {}",
            result.model_text()
        );
        assert_eq!(result.model_text(), "L2: two\nL3: three");
        assert_eq!(result.output["files"][0]["start_line"], 2);
        assert_eq!(result.output["files"][0]["end_line"], 3);

        let hash = result.output["files"][0]["hash"]
            .as_str()
            .expect("read must return hash");
        assert_eq!(hash, crate::file::file_shared::content_hash("one\ntwo\nthree\n"));
    }

    #[test]
    fn read_truncates_overlong_lines_with_marker() {

        let dir = tempfile::tempdir().unwrap();
        let long_line = "x".repeat(3000);
        std::fs::write(dir.path().join("long.txt"), format!("{long_line}\ntail\n")).unwrap();

        let result = exec_read(&serde_json::json!({
            "path": dir.path().join("long.txt").to_string_lossy(),
        }));

        assert!(result.is_success(), "{}", result.model_text());
        let text = result.model_text();
        assert!(
            text.contains("…[line truncated, 3000 chars total]"),
            "{text}"
        );
        assert!(text.contains("L2: tail"), "{text}");
        assert_eq!(
            result.output["files"][0]["truncated"],
            serde_json::json!(true)
        );

        let hash = result.output["files"][0]["hash"].as_str().unwrap();
        assert_eq!(
            hash,
            crate::file::file_shared::content_hash(&format!("{long_line}\ntail\n"))
        );
    }
}

#[test]
fn zero_line_is_tolerated_as_one() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x.txt"), "one\ntwo\n").unwrap();

    let result = exec_read(&serde_json::json!({
        "path": dir.path().join("x.txt").to_string_lossy(),
        "start_line": 0,
        "end_line": 1,
    }));
    assert!(
        result.is_success(),
        "0-based tolerance: {}",
        result.model_text()
    );
    assert_eq!(result.model_text(), "L1: one");
    assert_eq!(result.output["files"][0]["start_line"], 1);
}

#[test]
fn out_of_range_end_truncates_instead_of_rejecting() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x.txt"), "one\ntwo\nthree\nfour\n").unwrap();

    let result = exec_read(&serde_json::json!({
        "path": dir.path().join("x.txt").to_string_lossy(),
        "start_line": 2,
        "end_line": 99,
    }));
    assert!(
        result.is_success(),
        "end truncation should succeed: {}",
        result.model_text()
    );
    assert_eq!(result.model_text(), "L2: two\nL3: three\nL4: four");
    let meta = &result.output["files"][0];
    assert_eq!(meta["end_line"], 4);
    assert_eq!(meta["total_lines"], 4);
    assert!(!meta["truncated"].as_bool().unwrap());
}

#[test]
fn out_of_range_start_still_rejects() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x.txt"), "one\ntwo\n").unwrap();

    let result = exec_read(&serde_json::json!({
        "path": dir.path().join("x.txt").to_string_lossy(),
        "start_line": 10,
    }));
    assert!(!result.is_success());
    assert_eq!(result.payload.error.as_ref().unwrap().code, "line_out_of_range");
    assert_eq!(result.details["total_lines"], 2);
    assert!(result.details["hash"].as_str().is_some());
}

#[test]
fn read_schema_is_type_generated() {

    let schema = crate::file::tool_api::schema::schema_of::<ReadArgs>();
    assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    assert!(
        schema.get("oneOf").is_none(),
        "generated schema must not carry oneOf"
    );
    assert!(schema["properties"]["requests"].is_object());
    let properties = &schema["properties"];
    assert_eq!(properties["path"]["type"], serde_json::json!("string"));
    assert_eq!(properties["start_line"]["type"], serde_json::json!("integer"));
    assert_eq!(properties["end_line"]["type"], serde_json::json!("integer"));
    assert!(!properties["end_line"]["type"].is_array(), "{properties}");
    assert!(
        properties.get("if_hash").is_none(),
        "zombie if_hash must stay removed from read schema: {properties}"
    );
    let required: Vec<&serde_json::Value> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    assert!(required.is_empty(), "糖字段不得进 required：{required:?}");
}

#[test]
fn read_accepts_stringified_line_ranges_in_both_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("z.txt");
    std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
    let path = p.to_string_lossy().to_string();

    let sugar = exec_read(&json!({"path": path, "start_line": "2", "end_line": "3"}));
    assert!(sugar.is_success(), "{}", sugar.model_text());
    let batch = exec_read(&json!({
        "requests": [{"path": path, "start_line": "2", "end_line": "3"}]
    }));
    assert!(batch.is_success(), "{}", batch.model_text());
    assert_eq!(
        sugar.model_text(),
        batch.model_text(),
        "两条形状必须解析成同一个读取窗口"
    );

    for raw in ["3.5", "abc", "", "-1", "true"] {
        let bad = exec_read(&json!({"path": path, "end_line": raw}));
        assert!(!bad.is_success(), "{raw} 不得被接受");
        assert!(
            bad.model_text().contains("expected u64"),
            "{raw} → {}",
            bad.model_text()
        );
    }
}

#[test]
fn ledger_corrects_stale_line_numbers_after_edit() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("y.txt");
    std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
    let path = p.to_string_lossy().to_string();
    let files = crate::file::FileRuntime::default();

    let r1 = exec_read_with(&files, &serde_json::json!({ "path": path }));
    assert!(r1.is_success());

    let new_content = "one\nINS1\nINS2\ntwo\nthree\n";
    files.record_edit_with_shifts(&path, new_content, &[(2, 2)]);
    std::fs::write(&p, new_content).unwrap();

    let r2 = exec_read_with(
        &files,
        &serde_json::json!({
            "path": path,
            "start_line": 3,
            "end_line": 3,
        }),
    );
    assert!(
        r2.is_success(),
        "stale line correction: {}",
        r2.model_text()
    );
    assert_eq!(r2.model_text(), "[lines shifted +2 after edit: L3-L3 -> L5-L5]\nL5: three");
    let meta = &r2.output["files"][0];
    assert_eq!(meta["corrected"], serde_json::json!(true));
    assert_eq!(meta["original_lines"], serde_json::json!([3, 3]));
    assert_eq!(meta["line_offset"], serde_json::json!(2));
}

#[test]
fn external_modification_is_not_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("z.txt");
    std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
    let path = p.to_string_lossy().to_string();

    let r1 = exec_read(&serde_json::json!({ "path": path }));
    assert!(r1.is_success());

    std::fs::write(&p, "one\nEXT\nthree\n").unwrap();
    let r2 = exec_read(&serde_json::json!({
        "path": path,
        "start_line": 3,
        "end_line": 3,
    }));
    assert!(r2.is_success());
    let meta = &r2.output["files"][0];
    assert!(
        meta.get("corrected").is_none(),
        "external change must not be corrected"
    );
}

#[test]
fn write_clears_shift_chain() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("w.txt");
    std::fs::write(&p, "one\ntwo\n").unwrap();
    let path = p.to_string_lossy().to_string();
    let files = crate::file::FileRuntime::default();

    let r1 = exec_read_with(&files, &serde_json::json!({ "path": path }));
    assert!(r1.is_success());
    files.record_edit_with_shifts(&path, "one\ntwo\n", &[(1, 3)]);

    files.record_write(&path, "a\nb\nc\nd\n");
    std::fs::write(&p, "a\nb\nc\nd\n").unwrap();

    let r2 = exec_read_with(
        &files,
        &serde_json::json!({
            "path": path,
            "start_line": 3,
            "end_line": 3,
        }),
    );
    assert!(r2.is_success());
    assert_eq!(r2.model_text(), "L3: c");
    let meta = &r2.output["files"][0];
    assert!(
        meta.get("corrected").is_none(),
        "write semantics must clear the shift chain"
    );
}

#[test]
fn end_to_end_edit_then_stale_read_is_corrected() {

    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("e2e.txt");
    std::fs::write(&p, "a\nb\nc\nd\ne\n").unwrap();
    let path = p.to_string_lossy().to_string();
    let files = crate::file::FileRuntime::default();

    let r1 = exec_read_with(&files, &serde_json::json!({ "path": path }));
    assert!(r1.is_success());

    let e = crate::file::edit::exec_edit_with(&files, &serde_json::json!({
        "path": path,
        "old_str": "c",
        "new_str": "c\nC1\nC2",
    }));
    assert!(e.is_success(), "edit: {}", e.model_text());

    let r2 = exec_read_with(
        &files,
        &serde_json::json!({
            "path": path,
        "start_line": 5,
        "end_line": 5,
    }));
    assert!(r2.is_success(), "stale read: {}", r2.model_text());
    assert_eq!(r2.model_text(), "[lines shifted +2 after edit: L5-L5 -> L7-L7]\nL7: e");
    let meta = &r2.output["files"][0];
    assert_eq!(meta["corrected"], serde_json::json!(true));
    assert_eq!(meta["original_lines"], serde_json::json!([5, 5]));
    assert_eq!(meta["line_offset"], serde_json::json!(2));
}

#[test]
fn batch_read_respects_shared_budget_and_marks_skipped_files() {
    let dir = tempfile::tempdir().unwrap();
    let p1 = dir.path().join("f1.txt");
    let p2 = dir.path().join("f2.txt");
    let p3 = dir.path().join("f3.txt");
    let chunk = (1..=300)
        .map(|i| format!("row_{i:03}_abcdefghij"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&p1, &chunk).unwrap();
    std::fs::write(&p2, &chunk).unwrap();
    std::fs::write(&p3, &chunk).unwrap();

    let result = exec_read(&json!({
        "requests": [
            { "path": p1.to_string_lossy() },
            { "path": p2.to_string_lossy() },
            { "path": p3.to_string_lossy() },
        ]
    }));
    assert!(result.is_success(), "{}", result.model_text());
    let text = result.model_text();
    assert!(
        text.chars().count() <= crate::file::file_shared::READ_MAX_CHARS + 300,
        "batch body must stay aligned with READ_MAX_CHARS, got {}",
        text.chars().count()
    );
    assert!(text.contains("truncated at line"), "{text}");
    assert!(text.contains("skipped due to batch budget"), "{text}");
    assert!(text.contains("f3.txt"), "skipped marker must name f3.txt: {text}");
}

#[test]
fn multi_line_edit_records_shifts_for_later_reads() {

    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("p.txt");
    std::fs::write(&p, "a\nb\nc\nd\n").unwrap();
    let path = p.to_string_lossy().to_string();
    let files = crate::file::FileRuntime::default();
    let r1 = exec_read_with(&files, &serde_json::json!({ "path": path }));
    assert!(r1.is_success());

    let e = crate::file::edit::exec_edit_with(&files, &serde_json::json!({
        "path": path,
        "old_str": "b",
        "new_str": "B1\nB2",
    }));
    assert!(e.is_success(), "edit: {}", e.model_text());

    let r2 = exec_read_with(
        &files,
        &serde_json::json!({
        "path": path,
        "start_line": 4,
        "end_line": 4,
    }));
    assert!(r2.is_success(), "{}", r2.model_text());
    assert_eq!(r2.model_text(), "[lines shifted +1 after edit: L4-L4 -> L5-L5]\nL5: d");
    let meta = &r2.output["files"][0];
    assert_eq!(meta["corrected"], serde_json::json!(true));
    assert_eq!(meta["line_offset"], serde_json::json!(1));
}

#[test]
fn read_normalizes_mixed_endings_consistently() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("mixed.txt");
    std::fs::write(&p, "a\r\nb\rc\n").unwrap();
    let r = exec_read(&serde_json::json!({ "path": p.to_string_lossy() }));
    assert!(r.is_success(), "{}", r.model_text());
    assert_eq!(r.model_text(), "L1: a\nL2: b\nL3: c");

    let hash = r.output["files"][0]["hash"].as_str().unwrap();
    assert_eq!(hash, crate::file::file_shared::content_hash("a\nb\nc\n"));
}

#[test]
fn read_rejects_fifo_without_hanging() {
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        let path = fifo.to_string_lossy().to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = exec_read(&serde_json::json!({"path": path}));
            let _ = tx.send(r.model_text().to_string());
        });
        match rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(text) => assert!(text.contains("not a regular file"), "{text}"),
            Err(_) => panic!("read on FIFO hung (type guard regressed)"),
        }
    }
}

#[cfg(unix)]
#[test]
fn read_rejects_dev_null() {
    let r = exec_read(&serde_json::json!({"path": "/dev/null"}));
    assert!(!r.is_success());
    assert!(
        r.model_text().contains("not a regular file"),
        "{}",
        r.model_text()
    );
}

#[test]
fn read_rejects_oversized_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("big.txt");
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(crate::file::file_shared::READ_MAX_BYTES + 1).unwrap();
    let r = exec_read(&serde_json::json!({"path": p.to_string_lossy()}));
    assert!(!r.is_success());
    assert!(r.model_text().contains("read limit"), "{}", r.model_text());
}

#[test]
fn read_clamps_oversized_explicit_range_with_continuation_notice() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("many.rs");
    let content: String = (1..=600)
        .map(|i| format!("let line_{i} = {i};\n"))
        .collect();
    std::fs::write(&p, &content).unwrap();
    let path = p.to_string_lossy().to_string();

    let r = exec_read(&serde_json::json!({
        "path": path,
        "start_line": 100,
        "end_line": 580,
    }));
    assert!(
        r.is_success(),
        "oversized explicit range must clamp instead of failing: {}",
        r.model_text()
    );
    let text = r.model_text();
    assert!(text.contains("L100: let line_100 = 100;"), "{text}");
    assert!(text.contains("[truncated at line "), "{text}");
    assert!(text.contains("start_line="), "{text}");
    assert!(text.chars().count() <= crate::file::file_shared::READ_MAX_CHARS);
    assert_eq!(r.output["files"][0]["truncated"], serde_json::json!(true));
    let end_line = r.output["files"][0]["end_line"].as_u64().unwrap();
    assert!(end_line < 580 && end_line >= 100);
    assert!(text.contains(&format!("start_line={}", end_line + 1)), "{text}");
}
