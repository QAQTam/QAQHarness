
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ignore::WalkState;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::file::tool_api::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError};
use crate::file::walk_limit::{WalkLimit, WalkStop};

const DEFAULT_MAX_RESULTS: usize = 500;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlobArgs {
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct GlobOutput {
    pub matches: Vec<String>,
    pub truncated: bool,
    pub count: usize,
    /// walk 因 tool deadline 提前停走——结果不完整。非 wire（skip），只进
    /// model_text 提示。
    #[serde(skip)]
    #[schemars(skip)]
    pub deadline_hit: bool,
    /// walk 因调用被取消而提前停走。非 wire（skip）。
    #[serde(skip)]
    #[schemars(skip)]
    pub cancelled_hit: bool,
}

pub struct GlobTool;

impl GlobTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: GlobArgs,
    ) -> Result<GlobOutput, ToolExecutionError> {
        let pattern = args.pattern.trim();
        if pattern.is_empty() {
            return Err(glob_error(
                "glob: pattern is required (e.g. \"src/**/*.rs\")",
            ));
        }

        let max_results = DEFAULT_MAX_RESULTS;

        let glob = globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| glob_error(format!("glob: invalid pattern: {error}")))?;
        let matcher = glob.compile_matcher();

        let root_path = glob_root(ctx, args.path.as_deref());

        let limit = WalkLimit::from_ctx(ctx);
        let root = Arc::new(root_path);
        let matcher = Arc::new(matcher);
        let collected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let budget_hit = Arc::new(AtomicBool::new(false));
        let deadline_hit = Arc::new(AtomicBool::new(false));
        let cancelled_hit = Arc::new(AtomicBool::new(false));
        if crate::file::sandbox_fs::is_routed(ctx) {
            match crate::file::sandbox_fs::walk_files_in(ctx, root.as_path(), Some(50_000)) {
                Ok((files, walk_truncated)) => {
                    let mut matches = collected.lock().unwrap_or_else(|e| e.into_inner());
                    for path in files {
                        match limit.stopped() {
                            Some(WalkStop::Cancelled) => {
                                cancelled_hit.store(true, Ordering::Relaxed);
                                break;
                            }
                            Some(WalkStop::Deadline) => {
                                deadline_hit.store(true, Ordering::Relaxed);
                                break;
                            }
                            None => {}
                        }
                        let Ok(rel) = path.strip_prefix(root.as_path()) else {
                            continue;
                        };
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        if matcher.is_match(&rel_str) {
                            matches.push(rel_str);
                            if matches.len() >= max_results {
                                budget_hit.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                    }
                    if walk_truncated {
                        budget_hit.store(true, Ordering::Relaxed);
                    }
                }
                Err(error) => {
                    return Err(glob_error(format!("glob: {error}")));
                }
            }
        } else {
            let walker = ignore::WalkBuilder::new(root.as_path())

                .standard_filters(true)
                .require_git(false)
                .build_parallel();
            walker.run(|| {
                let root = Arc::clone(&root);
                let matcher = Arc::clone(&matcher);
                let collected = Arc::clone(&collected);
                let budget_hit = Arc::clone(&budget_hit);
                let deadline_hit = Arc::clone(&deadline_hit);
                let cancelled_hit = Arc::clone(&cancelled_hit);
                let limit = limit.clone();
                Box::new(move |entry| {
                    match limit.stopped() {
                        Some(WalkStop::Cancelled) => {
                            cancelled_hit.store(true, Ordering::Relaxed);
                            return WalkState::Quit;
                        }
                        Some(WalkStop::Deadline) => {
                            deadline_hit.store(true, Ordering::Relaxed);
                            return WalkState::Quit;
                        }
                        None => {}
                    }
                    let Ok(entry) = entry else {
                        return WalkState::Continue;
                    };
                    if !entry
                        .file_type()
                        .is_some_and(|file_type| file_type.is_file())
                    {
                        return WalkState::Continue;
                    }
                    let Ok(rel) = entry.path().strip_prefix(root.as_path()) else {
                        return WalkState::Continue;
                    };

                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    if matcher.is_match(&rel_str) {
                        let mut matches =
                            collected.lock().unwrap_or_else(|e| e.into_inner());
                        matches.push(rel_str);
                        if matches.len() >= max_results {
                            budget_hit.store(true, Ordering::Relaxed);
                            return WalkState::Quit;
                        }
                    }
                    WalkState::Continue
                })
            });
        }

        let mut matches =
            std::mem::take(&mut *collected.lock().unwrap_or_else(|e| e.into_inner()));
        let mut truncated = budget_hit.load(Ordering::Relaxed);
        matches.sort();

        if matches.len() > max_results {
            matches.truncate(max_results);
            truncated = true;
        }
        Ok(GlobOutput {
            count: matches.len(),
            matches,
            truncated,
            deadline_hit: deadline_hit.load(Ordering::Relaxed),
            cancelled_hit: cancelled_hit.load(Ordering::Relaxed),
        })
    }

}

fn glob_root(ctx: &ToolCallContext, raw_path: Option<&str>) -> PathBuf {
    let raw_path = raw_path.unwrap_or_default();
    let root = if raw_path.is_empty() {
        ctx.workspace_root.clone()
    } else {
        let path = Path::new(raw_path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            ctx.workspace_root.join(path)
        }
    };
    let normalized = crate::file::permission::normalize_lexically(&root);
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

fn glob_error(message: impl Into<String>) -> ToolExecutionError {
    ToolExecutionError::Recoverable(ToolError::new(ToolErrorKind::Execution, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("src/sub")).expect("mkdir src/sub");
        fs::create_dir_all(dir.path().join("crates/qaqh-a/src")).expect("mkdir crates");
        fs::write(dir.path().join("src/a.rs"), "fn a() {}\n").expect("write a.rs");
        fs::write(dir.path().join("src/sub/b.rs"), "fn b() {}\n").expect("write b.rs");
        fs::write(dir.path().join("src/data.txt"), "x\n").expect("write txt");
        fs::write(dir.path().join("src/.hidden.rs"), "fn h() {}\n").expect("write hidden");
        fs::write(
            dir.path().join("crates/qaqh-a/src/lib.rs"),
            "pub fn x() {}\n",
        )
        .expect("write lib.rs");
        fs::write(dir.path().join("README.md"), "# hi\n").expect("write readme");
        dir
    }

    fn ctx(root: &Path) -> ToolCallContext {
        ToolCallContext {
            call_id: "glob-test".to_string(),
            session_id: "glob-test-session".to_string(),
            workspace_root: root.to_path_buf(),
            permission_level: crate::file::permission::PermissionLevel::ReadOnly,
            sandbox: crate::file::tool_api::SandboxMode::Main,
            sandbox_spec: crate::file::tool_api::SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: crate::file::tool_api::CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: crate::file::tool_api::ToolCallSource::Model,
        }
    }

    fn parse_args(args: serde_json::Value) -> GlobArgs {
        serde_json::from_value(args).expect("valid glob args")
    }

    #[allow(clippy::result_large_err)]
    fn run(root: &Path, args: serde_json::Value) -> Result<GlobOutput, ToolExecutionError> {
        let mut args = args;
        if let Some(object) = args.as_object_mut() {
            object.insert(
                "path".to_string(),
                serde_json::json!(root.to_string_lossy().to_string()),
            );
        }
        GlobTool.execute(&ctx(root), parse_args(args))
    }

    fn error_code(error: ToolExecutionError) -> String {
        match error {
            ToolExecutionError::Recoverable(error) => error.code.as_str().to_string(),
            ToolExecutionError::Fatal(error) => error.code,
        }
    }

    #[test]
    fn glob_star_star_matches_recursively() {
        let dir = fixture();
        let output = run(dir.path(), serde_json::json!({ "pattern": "src/**/*.rs" }))
            .expect("glob succeeds");
        let list = &output.matches;
        assert!(list.contains(&"src/a.rs".to_string()));
        assert!(list.contains(&"src/sub/b.rs".to_string()));

        let single =
            run(dir.path(), serde_json::json!({ "pattern": "src/*.rs" })).expect("glob succeeds");
        let single_list = &single.matches;
        assert!(single_list.contains(&"src/a.rs".to_string()));
        assert!(!single_list.contains(&"src/sub/b.rs".to_string()));
    }

    #[test]
    fn glob_skips_hidden_and_gitignored() {
        let dir = fixture();
        fs::write(dir.path().join(".gitignore"), "data.txt\n").expect("gitignore");
        let output =
            run(dir.path(), serde_json::json!({ "pattern": "**/*" })).expect("glob succeeds");
        let list = &output.matches;
        assert!(list.contains(&"src/a.rs".to_string()));
        assert!(
            !list.contains(&"src/.hidden.rs".to_string()),
            "hidden must be skipped"
        );
        assert!(
            !list.contains(&"src/data.txt".to_string()),
            "gitignored must be skipped"
        );
    }

    #[test]
    fn glob_alternation_and_root_limiting() {
        let dir = fixture();
        let output = run(
            dir.path(),
            serde_json::json!({ "pattern": "crates/{qaqh-a,qaqh-b}/src/lib.rs" }),
        )
        .expect("glob succeeds");
        let list = &output.matches;
        assert!(list.contains(&"crates/qaqh-a/src/lib.rs".to_string()));
        assert!(!list.contains(&"README.md".to_string()));
    }

    #[test]
    fn glob_empty_path_anchors_to_session_workspace() {
        let dir = fixture();
        let tool_ctx = ctx(dir.path());

        let output = GlobTool
            .execute(
                &tool_ctx,
                parse_args(serde_json::json!({ "pattern": "src/a.rs" })),
            )
            .expect("glob succeeds");
        assert!(
            output.matches.contains(&"src/a.rs".to_string()),
            "empty path must search the session workspace"
        );

        let relative = GlobTool
            .execute(
                &tool_ctx,
                parse_args(serde_json::json!({ "pattern": "a.rs", "path": "src" })),
            )
            .expect("glob succeeds");
        assert!(relative.matches.contains(&"a.rs".to_string()));
    }

    #[test]
    fn glob_errors_preserve_legacy_code() {
        let dir = fixture();
        let invalid = run(
            dir.path(),
            serde_json::json!({ "pattern": "src/[unclosed" }),
        )
        .expect_err("invalid glob must error");
        assert_eq!(error_code(invalid), "execution");

        let blank = GlobTool
            .execute(
                &ctx(dir.path()),
                parse_args(serde_json::json!({ "pattern": "   " })),
            )
            .expect_err("blank pattern must error");
        assert_eq!(error_code(blank), "execution");

        assert!(
            serde_json::from_value::<GlobArgs>(serde_json::json!({})).is_err(),
            "missing pattern must fail schema decode"
        );

        let none = run(dir.path(), serde_json::json!({ "pattern": "*.toml" }))
            .expect("empty match is success");
        assert!(none.matches.is_empty(), "no match must yield an empty list");
        assert_eq!(none.count, 0);
    }

    #[test]
    fn glob_is_read_only_under_permission_engine() {

        use crate::file::permission::{PermissionDecision, PermissionLevel, needs_permission};
        let ws = std::env::temp_dir().join("qaqh-glob-perm");
        let decision = needs_permission(
            PermissionLevel::ReadOnly,
            "glob",
            &serde_json::json!({ "pattern": "**/*.rs" }),
            &ws,
            &Default::default(),
            crate::file::permission::ToolCategory::Read,
        );
        assert!(matches!(decision, PermissionDecision::AutoApprove));
    }

    #[test]
    fn glob_rejects_retired_max_results_and_requires_pattern() {
        assert!(
            serde_json::from_value::<GlobArgs>(serde_json::json!({
                "pattern": "**/*",
                "max_results": 2,
            }))
            .is_err(),
            "retired max_results must be rejected fail-closed"
        );
    }

    #[test]
    fn glob_schema_is_type_generated() {
        let schema = crate::file::tool_api::schema::schema_of::<GlobArgs>();
        assert!(
            schema["properties"]["pattern"].is_object(),
            "generated input schema must carry pattern"
        );
        assert!(
            schema["properties"].get("max_results").is_none(),
            "retired max_results must not appear in schema: {schema}"
        );
        assert_eq!(schema["required"], serde_json::json!(["pattern"]));
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    }

    #[test]
    fn glob_stops_at_deadline_and_cancellation() {
        let dir = fixture();

        let mut tool_ctx = ctx(dir.path());
        tool_ctx.timeout = Duration::from_nanos(1);
        let output = GlobTool
            .execute(&tool_ctx, parse_args(serde_json::json!({ "pattern": "**/*" })))
            .expect("deadline stop is a partial result, not an error");
        assert!(output.deadline_hit, "1ns deadline must trip");

        let tool_ctx = ctx(dir.path());
        tool_ctx.cancellation.cancel();
        let output = GlobTool
            .execute(&tool_ctx, parse_args(serde_json::json!({ "pattern": "**/*" })))
            .expect("cancelled stop is a partial result, not an error");
        assert!(output.cancelled_hit);
    }
}
