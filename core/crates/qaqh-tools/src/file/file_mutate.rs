
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::file_shared::{
    atomic_write, content_hash, diff_stats_between, normalize_newlines, unified_diff,
};
use crate::file::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};

fn write_error(path: &str, error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let hint = match error.kind() {
        ErrorKind::NotFound => {
            "The parent directory may not exist. Use exec command \"ls -la\" to inspect it, and create the directory first."
        }
        ErrorKind::PermissionDenied => {
            "The target is not writable (read-only attribute or missing permissions). Check with exec command \"ls -la\", and remove the read-only flag if needed."
        }
        ErrorKind::IsADirectory => {
            "The target path is a directory, not a file. Use delete first, or write to a file path instead."
        }
        ErrorKind::StorageFull => "The disk is full. Free up space or choose another location.",
        _ => "Check disk space, file locks (another process may hold the file), and permissions.",
    };
    format!("[ERROR] Cannot write {path}: {error} [HINT] {hint}")
}

pub fn mutation_change_summary(path: &str, added: u32, removed: u32) -> String {
    if added == 0 && removed == 0 {
        format!("{path} · no changes")
    } else {
        format!("{path} · +{added} -{removed}")
    }
}

pub fn mutation_error(
    code: &str,
    message: impl Into<String>,
    hint: Option<&str>,
    details: Value,
) -> ToolExecutionError {
    mutation_error_with_retryable(code, message, None, hint, details)
}

pub(crate) fn mutation_error_with_retryable(
    code: &str,
    message: impl Into<String>,
    retryable: Option<bool>,
    hint: Option<&str>,
    details: Value,
) -> ToolExecutionError {
    let kind = if code == "stale_file" {
        ToolErrorKind::Conflict
    } else if code == "not_found" || code.ends_with("_not_found") {
        ToolErrorKind::NotFound
    } else {
        ToolErrorKind::Execution
    };
    let mut error = ToolError::new(kind, message);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    if let Some(retryable) = retryable {
        error.retryable = retryable;
    }
    if let Some(hint) = hint {
        error = error.with_hint(hint);
    }
    error.details = Some(details);
    ToolExecutionError::Recoverable(error)
}

fn write_io_error(path: &str, error: &std::io::Error) -> ToolExecutionError {
    mutation_error(
        "tool_error",
        write_error(path, error),
        None,
        json!({"path": path}),
    )
}

pub fn resolve_mutation_path(ctx: &ToolCallContext, raw_path: &str) -> String {
    if raw_path.is_empty() {
        return String::new();
    }
    let path = Path::new(raw_path);
    if path.is_absolute() {
        return crate::file::permission::normalize_lexically(path)
            .to_string_lossy()
            .to_string();
    }
    let workspace = ctx.workspace_root.to_string_lossy();
    if workspace.is_empty() || workspace == "." {
        return raw_path.to_string();
    }
    let joined = ctx.workspace_root.join(path);
    crate::file::permission::normalize_lexically(&joined)
        .to_string_lossy()
        .to_string()
}

fn trash_dir(ctx: &ToolCallContext) -> PathBuf {
    if let Ok(dir) = std::env::var("QAQH_TRASH_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let workspace = ctx.workspace_root.to_string_lossy();
    let root = if !workspace.is_empty() && workspace != "." {
        ctx.workspace_root.clone()
    } else {
        qaqh_config::platform::data_dir().join("workspace")
    };
    root.join(".qaqh/trash")
}

fn trash_display_path(trash: &Path, project_root: &Path) -> String {
    trash
        .strip_prefix(project_root)
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| trash.to_string_lossy().to_string())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteArgs {
    #[serde(alias = "file_path")]
    pub path: String,
    pub content: String,
    /// Append (default false)
    #[serde(default)]
    pub append: bool,
    /// Preview only
    #[serde(default)]
    pub dry_run: bool,
    /// Hash from prior read (optional)
    #[serde(default)]
    pub expected_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WriteOutput {
    pub status: String,
    pub path: String,
    pub operation: String,
    pub bytes: usize,
    pub lines: usize,
    pub lines_added: u32,
    pub lines_removed: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_changed_line: Option<u32>,
    pub created: bool,
    pub no_changes: bool,
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_id: Option<String>,
}

pub struct WriteTool {

    pub files: crate::file::FileRuntime,
}

impl WriteTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WriteArgs,
    ) -> Result<WriteOutput, ToolExecutionError> {
        let WriteArgs {
            path: raw_path,
            content,
            append,
            dry_run,
            expected_hash,
        } = args;
        let path = resolve_mutation_path(ctx, &raw_path);
        if let Err(guard) = crate::file::file_shared::ensure_writable_regular_target(&path) {
            let hint = guard.hint().unwrap_or_default();
            return Err(mutation_error(
                "tool_error",
                format!(
                    "[ERROR] Cannot write {raw_path}: {} [HINT] {hint}",
                    guard.message()
                ),
                None,
                json!({"path": &path}),
            ));
        }

        if !dry_run && let Some(parent) = Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let bytes = content.len();
        let lines = content.lines().count();
        let old_content = std::fs::read_to_string(&path).ok();
        let normalized_old = old_content
            .as_deref()
            .map(normalize_newlines)
            .map(|(content, _)| content)
            .unwrap_or_default();
        let expected_hash = expected_hash.as_deref().unwrap_or("");

        if !expected_hash.is_empty() {
            let actual_hash = content_hash(&normalized_old);
            if actual_hash != expected_hash {
                return Err(mutation_error(
                    "stale_file",
                    "stale_file: File content changed since the referenced read",
                    Some("Use read to obtain current content and hash, then retry the edit."),
                    json!({
                        "path": &path,
                        "expected_hash": expected_hash,
                        "actual_hash": actual_hash,
                    }),
                ));
            }
        }

        if expected_hash.is_empty()
            && let Some(known) = self.files.last_hash(&path)
        {
            let disk_lf_hash = content_hash(&normalized_old);
            if known != disk_lf_hash {
                return Err(mutation_error(
                    "stale_file",
                    "stale_file: File was modified outside the tool since the last read/edit",
                    Some("Use read to refresh the tool's view of the file, then retry the write."),
                    json!({
                        "path": &path,
                        "expected_hash": known,
                        "actual_hash": disk_lf_hash,
                    }),
                ));
            }
        }

        let (old_norm, _) = normalize_newlines(old_content.as_deref().unwrap_or(""));
        let preview = if append {
            format!("{normalized_old}{content}")
        } else {
            content.clone()
        };
        let (new_norm, _) = normalize_newlines(&preview);
        let diff = unified_diff(&old_norm, &new_norm, &path);
        let no_changes = old_content.is_some() && diff.is_empty();

        if dry_run {
            let mut pending_args = serde_json::Map::new();
            pending_args.insert("path".to_string(), json!(raw_path));
            pending_args.insert("content".to_string(), json!(content));
            if append {
                pending_args.insert("append".to_string(), json!(true));
            }
            pending_args.insert(
                "expected_hash".to_string(),
                json!(content_hash(&normalized_old)),
            );
            let pending_id = crate::file::pending::store("write", &Value::Object(pending_args));
            let (lines_added, lines_removed, first_changed_line) = if diff.is_empty() {
                (0, 0, None)
            } else {
                let (added, removed, first_line) = diff_stats_between(&old_norm, &new_norm);
                (added, removed, Some(first_line))
            };
            return Ok(WriteOutput {
                status: "ok".to_string(),
                path,
                operation: "dry_run".to_string(),
                bytes,
                lines,
                lines_added,
                lines_removed,
                first_changed_line,
                created: old_content.is_none(),
                no_changes,
                dry_run: true,
                pending_id: Some(pending_id),
            });
        }

        if append {
            use std::io::Write;
            let mut file = match std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)
            {
                Ok(file) => file,
                Err(error) => return Err(write_io_error(&path, &error)),
            };
            match file.write_all(content.as_bytes()) {
                Ok(_) => {

                    let full = match &old_content {
                        Some(old) => format!("{old}{content}"),
                        None => content.clone(),
                    };
                    self.files.record_write(&path, &full);
                    crate::file::journal::record_change(
                        &ctx.session_id,
                        "",
                        "write",
                        &raw_path,
                        "append",
                        old_content.as_deref(),
                        Some(&full),
                        "ok",
                    );
                    let (lines_added, first_changed_line) = match &old_content {
                        Some(old) => {
                            let old_line_count = old.lines().count();
                            let first_line = if old_line_count == 0 {
                                1u32
                            } else {
                                old_line_count as u32 + 1
                            };
                            (lines as u32, Some(first_line))
                        }
                        None => (lines as u32, Some(1)),
                    };
                    return Ok(WriteOutput {
                        status: "ok".to_string(),
                        path,
                        operation: "append".to_string(),
                        bytes,
                        lines,
                        lines_added,
                        lines_removed: 0,
                        first_changed_line,
                        created: old_content.is_none(),
                        no_changes,
                        dry_run: false,
                        pending_id: None,
                    });
                }
                Err(error) => return Err(write_io_error(&path, &error)),
            }
        }

        match atomic_write(&path, &content) {
            Ok(_) => {
                self.files.record_write(&path, &content);
                crate::file::journal::record_change(
                    &ctx.session_id,
                    "",
                    "write",
                    &raw_path,
                    "overwrite",
                    old_content.as_deref(),
                    Some(&content),
                    "ok",
                );
                let (lines_added, lines_removed, first_changed_line) =
                    if let Some(ref old) = old_content {
                        let (old_norm, _) = normalize_newlines(old);
                        let (new_norm, _) = normalize_newlines(&content);
                        if old_norm == new_norm {
                            (0, 0, None)
                        } else {
                            let (added, removed, first_line) =
                                diff_stats_between(&old_norm, &new_norm);
                            (added, removed, Some(first_line))
                        }
                    } else {
                        (lines as u32, 0, Some(1))
                    };
                Ok(WriteOutput {
                    status: "ok".to_string(),
                    path,
                    operation: "overwrite".to_string(),
                    bytes,
                    lines,
                    lines_added,
                    lines_removed,
                    first_changed_line,
                    created: old_content.is_none(),
                    no_changes,
                    dry_run: false,
                    pending_id: None,
                })
            }
            Err(error) => Err(write_io_error(&path, &error)),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteArgs {
    #[serde(alias = "file_path")]
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DeleteOutput {
    pub status: String,
    pub path: String,
    pub trash_path: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

pub struct DeleteTool {

    pub files: crate::file::FileRuntime,
}

impl DeleteTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: DeleteArgs,
    ) -> Result<DeleteOutput, ToolExecutionError> {
        let raw_path = args.path;
        let path = resolve_mutation_path(ctx, &raw_path);
        let source = Path::new(&path);
        if !source.exists() {
            return Err(mutation_error(
                "not_found",
                format!("not_found: {path} does not exist"),
                Some("Use exec command \"ls -la\" to verify."),
                json!({"path": &path}),
            ));
        }

        if let Ok(raw) = std::fs::read_to_string(&path) {
            let (lf, _) = normalize_newlines(&raw);
            if let Some(known) = self.files.last_hash(&path) {
                let disk_lf_hash = content_hash(&lf);
                if known != disk_lf_hash {
                    return Err(mutation_error(
                        "stale_file",
                        "stale_file: File was modified outside the tool since the last read/edit",
                        Some(
                            "Use read to refresh the tool's view of the file, then retry the delete.",
                        ),
                        json!({
                            "path": &path,
                            "expected_hash": known,
                            "actual_hash": disk_lf_hash,
                        }),
                    ));
                }
            }
        }

        let trash_root = trash_dir(ctx);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let workspace = ctx.workspace_root.to_string_lossy().to_string();
        let project_root = if !workspace.is_empty() && workspace != "." {
            Path::new(&workspace)
        } else {
            Path::new(".")
        };
        let rel = if let Ok(stripped) = source.strip_prefix(project_root) {
            stripped.to_string_lossy().to_string()
        } else if let Some(name) = source.file_name() {
            name.to_string_lossy().to_string()
        } else {
            path.replace(['/', '\\', ':'], "__")
        };
        let safe_name = rel.replace(['/', '\\', ':'], "__");
        let trash_path = trash_root.join(format!("{safe_name}.{ts}"));
        if let Some(parent) = trash_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let journal_before = std::fs::read_to_string(&path).ok();

        match std::fs::rename(source, &trash_path) {
            Ok(_) => {
                self.files.record_delete(&path);
                crate::file::journal::record_change(
                    &ctx.session_id,
                    "",
                    "delete",
                    &raw_path,
                    "delete",
                    journal_before.as_deref(),
                    None,
                    "ok",
                );
                let trash_path_abs = trash_path.clone();
                let trash_path = trash_display_path(&trash_path, project_root);
                Ok(DeleteOutput {
                    status: "ok".to_string(),
                    path: path.clone(),
                    content: format!("Moved to trash: {trash_path}"),
                    hint: Some(format!(
                        "Restore with exec command \"mv '{}' '{}'\"",
                        trash_path_abs.display(),
                        path
                    )),
                    trash_path,
                })
            }
            Err(_error) => {
                if source.is_dir() {
                    return Err(mutation_error(
                        "cross_device_dir",
                        "Cannot trash directory across devices",
                        Some(&format!(
                            "Use exec command \"rm -rf '{}'\" for cross-device deletion.",
                            path
                        )),
                        json!({"path": &path}),
                    ));
                }
                if let Err(error) = std::fs::copy(source, &trash_path) {
                    return Err(mutation_error(
                        "copy_failed",
                        error.to_string(),
                        Some("Check permissions and disk space."),
                        json!({"path": &path}),
                    ));
                }
                match std::fs::remove_file(source) {
                    Ok(_) => {
                        self.files.record_delete(&path);
                        crate::file::journal::record_change(
                            &ctx.session_id,
                            "",
                            "delete",
                            &raw_path,
                            "delete",
                            journal_before.as_deref(),
                            None,
                            "ok",
                        );
                        let trash_path_abs = trash_path.clone();
                        let trash_path = trash_display_path(&trash_path, project_root);
                        Ok(DeleteOutput {
                            status: "ok".to_string(),
                            path: path.clone(),
                            content: format!("Moved to trash (cross-device): {trash_path}"),
                            hint: Some(format!(
                                "Restore with exec command \"cp '{}' '{}'\"",
                                trash_path_abs.display(),
                                path
                            )),
                            trash_path,
                        })
                    }
                    Err(error) => Err(mutation_error(
                        "delete_failed",
                        format!("Copied to trash but could not remove original: {error}"),
                        Some(&format!(
                            "Original still at {path}; remove it manually or retry."
                        )),
                        json!({
                            "path": &path,
                            "trash_path": trash_display_path(&trash_path, project_root),
                            "copied_to_trash": true,
                        }),
                    )),
                }
            }
        }
    }

}

#[cfg(test)]
pub(super) fn exec_write_file(args: &Value) -> crate::file::support::test_wire::TestToolResult {
    exec_write_file_with(&crate::file::FileRuntime::default(), args)
}

#[cfg(test)]
pub(super) fn exec_write_file_with(files: &crate::file::FileRuntime, args: &Value) -> crate::file::support::test_wire::TestToolResult {
    let ctx = test_tool_context_in(".", "write-compat", std::time::Duration::from_secs(60));
    let typed: WriteArgs =
        serde_json::from_value(args.clone()).expect("write args decode");
    crate::file::support::test_wire::wire_of(
        || WriteTool { files: files.clone() }.execute(&ctx, typed),
        |out| format!("[OK] {} +{} -{}", out.path, out.lines_added, out.lines_removed),
    )
}

#[cfg(test)]
pub(crate) fn test_tool_context(call_id: &str, timeout: Duration) -> ToolCallContext {
    test_tool_context_in(".", call_id, timeout)
}

#[cfg(test)]
pub(crate) fn test_tool_context_in(
    workspace: &str,
    call_id: &str,
    timeout: Duration,
) -> ToolCallContext {
    let root = if workspace.is_empty() {
        PathBuf::from(".")
    } else {
        PathBuf::from(workspace)
    };
    ToolCallContext {
        call_id: call_id.to_string(),
        session_id: String::new(),
        workspace_root: root.clone(),
        permission_level: crate::file::permission::PermissionLevel::from_u8(0),
        sandbox: crate::file::tool_api::SandboxMode::Main,
        sandbox_spec: crate::file::tool_api::SandboxSpec::workspace_write(root),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout,
        cancellation: crate::file::tool_api::CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: crate::file::tool_api::ToolCallSource::Model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::permission::PermissionLevel as TestPermissionLevel;
    use crate::file::tool_api::{
        CancellationToken as TestCancellationToken, SandboxMode as TestSandboxMode,
        ToolCallSource as TestToolCallSource,
    };
    use std::sync::{Mutex, OnceLock};

    static DELETE_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn claude_style_file_path_is_accepted_without_touching_the_schema() {
        let write: WriteArgs =
            serde_json::from_value(serde_json::json!({"file_path": "a.rs", "content": "x"}))
                .expect("write file_path");
        assert_eq!(write.path, "a.rs");
        let delete: DeleteArgs = serde_json::from_value(serde_json::json!({"file_path": "b.rs"}))
            .expect("delete file_path");
        assert_eq!(delete.path, "b.rs");

        for schema in [
            crate::file::tool_api::schema::schema_of::<WriteArgs>(),
            crate::file::tool_api::schema::schema_of::<DeleteArgs>(),
        ] {
            assert!(
                schema["properties"].get("file_path").is_none(),
                "alias 不得出现在模型面 schema: {schema}"
            );
            assert_eq!(schema["additionalProperties"], false);
        }
    }

    static JOURNAL_ISOLATION: OnceLock<tempfile::TempDir> = OnceLock::new();

    fn isolate_journal_root() {
        JOURNAL_ISOLATION.get_or_init(|| {
            let dir = tempfile::tempdir().expect("journal tempdir");

            unsafe { std::env::set_var("QAQH_JOURNAL_DIR", dir.path()) };
            dir
        });
    }

    fn write(args: Value) -> Value {
        exec_write_file(&args).output.clone()
    }

    fn write_error_text(args: Value) -> String {
        exec_write_file(&args).model_text().to_string()
    }

    fn test_ctx(root: &Path) -> ToolCallContext {
        isolate_journal_root();
        ToolCallContext {
            call_id: "test-call".to_string(),
            session_id: "test-session".to_string(),
            workspace_root: root.to_path_buf(),
            permission_level: TestPermissionLevel::ReadOnly,
            sandbox: TestSandboxMode::Main,
            sandbox_spec: crate::file::tool_api::SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: TestCancellationToken::new(),
                exec_progress: None,
            exec_host: None,
            official_web: None,
            source: TestToolCallSource::Model,
        }
    }

    fn execute_write(root: &Path, args: Value) -> crate::file::support::test_wire::TestToolResult {
        execute_write_with(&crate::file::FileRuntime::default(), root, args)
    }

    fn execute_write_with(
        files: &crate::file::FileRuntime,
        root: &Path,
        args: Value,
    ) -> crate::file::support::test_wire::TestToolResult {
        let typed: WriteArgs = serde_json::from_value(args).expect("write args decode");
        crate::file::support::test_wire::wire_of(
            || WriteTool { files: files.clone() }.execute(&test_ctx(root), typed),
            |out| {
                format!(
                    "[OK] {} +{} -{}",
                    out.path, out.lines_added, out.lines_removed
                )
            },
        )
    }

    fn execute_delete(root: &Path, args: Value) -> crate::file::support::test_wire::TestToolResult {
        execute_delete_with(&crate::file::FileRuntime::default(), root, args)
    }

    fn execute_delete_with(
        files: &crate::file::FileRuntime,
        root: &Path,
        args: Value,
    ) -> crate::file::support::test_wire::TestToolResult {
        let typed: DeleteArgs = serde_json::from_value(args).expect("delete args decode");
        crate::file::support::test_wire::wire_of(
            || DeleteTool { files: files.clone() }.execute(&test_ctx(root), typed),
            |out| format!("deleted {}", out.path),
        )
    }

    #[test]
    fn typed_dry_run_carries_pending_id_in_canonical_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dry-run.txt");
        std::fs::write(&path, "old\n").unwrap();
        let result = execute_write(
            dir.path(),
            json!({"path": path, "content": "new\n", "dry_run": true}),
        );
        assert!(result.is_success());
        assert_eq!(result.output["status"], json!("ok"));
        assert_eq!(result.output["dry_run"], json!(true));
        assert!(result.output["pending_id"].as_str().is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\n");
    }

    #[test]
    fn overwrite_reports_the_line_delta_without_echoing_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "line1\nline2\nline3\n").unwrap();
        let out = write(json!({
            "path": path, "content": "line1\nCHANGED\nline3\n"
        }));
        assert_eq!(out["status"], json!("ok"), "got: {out}");
        assert_eq!(out["operation"], json!("overwrite"));
        assert_eq!(out["lines_added"], json!(1));
        assert_eq!(out["lines_removed"], json!(1));
        assert_eq!(out["first_changed_line"], json!(2));
        assert_eq!(out["created"], json!(false));

        assert!(!out.to_string().contains("CHANGED"), "content echo leaked: {out}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "line1\nCHANGED\nline3\n"
        );
    }

    #[test]
    fn typed_write_output_reports_the_line_delta() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("typed.txt");
        std::fs::write(&path, "old\n").unwrap();
        let typed: WriteArgs = serde_json::from_value(json!({"path": path, "content": "new\n"}))
            .expect("write args decode");
        let outcome = WriteTool { files: crate::file::FileRuntime::default() }
            .execute(&test_ctx(dir.path()), typed)
            .expect("write must not return fatal");
        assert_eq!(outcome.status, "ok");
        assert_eq!(outcome.operation, "overwrite");
        assert_eq!(outcome.lines_added, 1);
        assert_eq!(outcome.lines_removed, 1);
        assert_eq!(outcome.first_changed_line, Some(1));
        assert!(!outcome.created);
    }

    #[test]
    fn dry_run_reports_a_preview_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.txt");
        std::fs::write(&path, "old\n").unwrap();
        let out = write(json!({
            "path": path, "content": "new\n", "dry_run": true
        }));
        assert_eq!(out["dry_run"], json!(true), "got: {out}");
        assert_eq!(out["operation"], json!("dry_run"));
        assert_eq!(out["lines_added"], json!(1));
        assert_eq!(out["lines_removed"], json!(1));
        assert!(
            out["pending_id"].as_str().is_some_and(|id| !id.is_empty()),
            "dry_run must expose a pending_id: {out}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old\n");
    }

    #[test]
    fn append_reports_the_added_count_without_content_echo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.txt");
        std::fs::write(&path, "a\nb\n").unwrap();
        let out = write(json!({
            "path": path, "content": "appended-line\n", "append": true
        }));
        assert_eq!(out["status"], json!("ok"), "got: {out}");
        assert_eq!(out["operation"], json!("append"));
        assert_eq!(out["lines_added"], json!(1));
        assert_eq!(out["lines_removed"], json!(0));
        assert_eq!(out["first_changed_line"], json!(3));
        assert!(
            !out.to_string().contains("appended-line"),
            "content echo leaked: {out}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "a\nb\nappended-line\n"
        );
    }

    #[test]
    fn write_error_classifies_by_io_kind() {
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "no such dir");
        let out = write_error("x/y.txt", &err);
        assert!(
            out.starts_with("[ERROR] Cannot write x/y.txt"),
            "got: {out}"
        );
        assert!(out.contains("[HINT]"), "got: {out}");
        assert!(
            out.contains("parent directory"),
            "kind-specific hint missing: {out}"
        );
        let err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let out = write_error("x/y.txt", &err);
        assert!(
            out.contains("read-only"),
            "kind-specific hint missing: {out}"
        );
    }

    #[test]
    fn write_to_directory_path_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub");
        std::fs::create_dir(&path).unwrap();
        let out = write_error_text(json!({
            "path": path.to_string_lossy(), "content": "x"
        }));
        assert!(out.starts_with("[ERROR]"), "got: {out}");
        assert!(out.contains("[HINT]"), "got: {out}");
    }

    #[test]
    fn mixed_endings_read_then_write_has_no_false_stale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.txt");
        std::fs::write(&path, "a\r\nb\rc\n").unwrap();
        let raw_path = path.to_string_lossy().to_string();

        let files = crate::file::FileRuntime::default();
        files.record_read(&raw_path, "a\nb\nc\n", 3);
        let result = execute_write_with(
            &files,
            dir.path(),
            json!({"path": raw_path, "content": "a\r\nB\rc\n"}),
        );
        assert!(result.is_success(), "{}", result.model_text());
    }

    #[cfg(unix)]
    #[test]
    fn write_symlink_target_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "hello\n").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let out = write_error_text(json!({"path": link, "content": "WORLD\n"}));
        assert!(out.contains("symbolic link"), "got: {out}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello\n");
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn delete_returns_typed_output_and_moves_file_to_trash() {
        let _guard = DELETE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("delete-me.txt");
        std::fs::write(&path, "bye\n").unwrap();
        let typed: DeleteArgs = serde_json::from_value(json!({"path": path})).expect("delete args decode");
        let outcome = DeleteTool { files: crate::file::FileRuntime::default() }
            .execute(&test_ctx(dir.path()), typed)
            .expect("delete must not return fatal");
        assert_eq!(outcome.status, "ok");
        let result = crate::file::support::test_wire::wire_of(
            || Ok::<_, crate::file::tool_api::ToolExecutionError>(outcome),
            |out| format!("deleted {}", out.path),
        );
        assert!(result.is_success());
        assert_eq!(result.output["status"], json!("ok"));
        assert_eq!(
            result.output["path"],
            json!(path.to_string_lossy().to_string())
        );
        assert!(!path.exists());
        let trash_path = result.output["trash_path"].as_str().unwrap();

        assert!(
            trash_path.starts_with(".qaqh/trash/"),
            "工作区内 trash 应给相对形，实得 {trash_path}"
        );
        assert!(
            dir.path().join(trash_path).exists(),
            "trash 副本必须真的存在：{trash_path}"
        );

        let file_name = Path::new(trash_path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            file_name.starts_with("delete-me.txt."),
            "trash 条目名应带时间戳后缀，实得 {file_name}"
        );
    }

    #[test]
    fn delete_moves_the_original_bytes_to_trash() {
        let _guard = DELETE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.txt");
        std::fs::write(&path, "keep\r\nbye\r\n").unwrap();
        let typed: DeleteArgs = serde_json::from_value(json!({"path": path})).expect("delete args decode");
        let outcome = DeleteTool { files: crate::file::FileRuntime::default() }
            .execute(&test_ctx(dir.path()), typed)
            .expect("delete must not return fatal");
        assert_eq!(outcome.status, "ok");
        assert!(!path.exists());
        let trash_copy = dir.path().join(&outcome.trash_path);
        assert_eq!(
            std::fs::read_to_string(&trash_copy).expect("trash copy must exist"),
            "keep\r\nbye\r\n",
            "原件必须逐字节保留在 trash：{}",
            outcome.trash_path
        );
        let wire = serde_json::to_string(&outcome).expect("serialize delete output");
        assert!(
            !wire.contains("keep"),
            "删除结果不得把正文回带进 wire: {wire}"
        );
    }

    #[test]
    fn delete_honors_trash_dir_override() {
        let _guard = DELETE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = dir.path().join("out-trash.txt");
        std::fs::write(&path, "bye\n").unwrap();

        unsafe { std::env::set_var("QAQH_TRASH_DIR", outside.path()) };
        let typed: DeleteArgs = serde_json::from_value(json!({ "path": path })).expect("delete args decode");
        let result = crate::file::support::test_wire::wire_of(
            || DeleteTool { files: crate::file::FileRuntime::default() }.execute(&test_ctx(dir.path()), typed),
            |out| format!("deleted {}", out.path),
        );

        unsafe { std::env::remove_var("QAQH_TRASH_DIR") };

        assert!(result.is_success(), "{}", result.model_text());
        let trash_path = result.output["trash_path"].as_str().unwrap();
        let trash = Path::new(trash_path);

        assert!(
            trash.is_absolute(),
            "工作区外的 trash 必须给绝对路径，实得 {trash_path}"
        );
        assert!(trash.exists(), "覆盖后的 trash 必须存在：{trash_path}");
        assert!(
            trash.starts_with(outside.path()),
            "QAQH_TRASH_DIR 必须生效，实得 {trash_path}"
        );
        assert!(
            !trash.starts_with(dir.path()),
            "覆盖后不得有任何副本留在工作区内：{trash_path}"
        );

        assert!(
            !dir.path().join(".qaqh").join("trash").exists(),
            "覆盖生效后不得回退创建 .qaqh/trash"
        );
    }

    #[test]
    fn delete_missing_file_is_a_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.txt");
        let result = execute_delete(dir.path(), json!({"path": path}));
        assert!(!result.is_success());
        assert_eq!(result.payload.error.as_ref().unwrap().code, "not_found");
        assert!(result.model_text().contains("not_found"));
    }

    #[test]
    fn delete_stale_ledger_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.txt");
        std::fs::write(&path, "original\n").unwrap();
        let raw_path = path.to_string_lossy().to_string();

        let files = crate::file::FileRuntime::default();
        files.record_read(&raw_path, "original\n", 1);
        std::fs::write(&path, "changed outside\n").unwrap();
        let result = execute_delete_with(&files, dir.path(), json!({"path": raw_path}));
        assert!(!result.is_success());
        assert_eq!(result.payload.error.as_ref().unwrap().code, "stale_file");
        assert!(path.exists());
    }
}
