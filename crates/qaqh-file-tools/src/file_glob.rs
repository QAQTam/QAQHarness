//! Native glob tool: workspace-rooted path listing with gitignore-style patterns.
//!
//! Pure in-process implementation (`globset` matcher + `ignore` **parallel**
//! walker — 与 rg --files 同一遍历姿态) — **no shell, no external binaries**.
//! Sandbox-safe: `ReadOnly` risk, workspace-rooted, hidden/gitignored paths
//! skipped by default. `ctx.timeout`/cancellation 是每个条目都会消费的硬
//! 护栏（2026-11-17 复盘：曾经 15 万文件裸 walk 236s 无法中断）。
//!
//! Syntax is identical to `rg -g` / gitignore / VS Code file search:
//! - `*` matches within one path segment (does NOT cross `/`)
//! - `**` matches across any number of directories
//! - `?` matches a single character
//! - `[a-z]` / `[abc]` character classes
//! - `{a,b}` alternation

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ignore::WalkState;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ToolRisk;
use crate::tool_api::{ToolCallContext, ToolError, ToolErrorKind, ToolExecutionError};
use crate::walk_limit::{WalkLimit, WalkStop};

/// 默认返回上限：防超大仓库结果爆炸（`rg --files` 语义下的熔断）。
const DEFAULT_MAX_RESULTS: usize = 500;
const MAX_RESULTS_CAP: usize = 10_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlobArgs {
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
    /// Max results (default 500)
    #[serde(default)]
    pub max_results: Option<u64>,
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

impl GlobOutput {
    fn stop_note(&self) -> Option<&'static str> {
        if self.cancelled_hit {
            Some("... stopped: call cancelled — results are INCOMPLETE")
        } else if self.deadline_hit {
            Some(
                "... stopped: walk deadline exceeded — results are INCOMPLETE (narrow `path`, or use exec rg on huge unignored trees)",
            )
        } else {
            None
        }
    }

    fn model_text(&self) -> String {
        let mut text = self.matches.join("\n");
        if self.truncated {
            text.push_str(&format!(
                "\n... truncated at {} matches",
                self.matches.len()
            ));
        }
        if let Some(note) = self.stop_note() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(note);
        }
        if text.is_empty() {
            text = "(no files match the pattern)".to_string();
        }
        text
    }

    fn display_summary(&self) -> String {
        let mut summary = format!(
            "{} match{}",
            self.count,
            if self.count == 1 { "" } else { "es" }
        );
        if self.truncated {
            summary.push_str(" · truncated");
        }
        if self.stop_note().is_some() {
            summary.push_str(" · incomplete");
        }
        summary
    }
}

pub struct GlobTool;

impl GlobTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 `AsyncTool::run` 桥接）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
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

        let max_results = args
            .max_results
            .unwrap_or(DEFAULT_MAX_RESULTS as u64)
            .clamp(1, MAX_RESULTS_CAP as u64) as usize;

        // gitignore 风格：`*` 不跨 `/`（与 rg -g / VS Code 一致）。
        let glob = globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| glob_error(format!("glob: invalid pattern: {error}")))?;
        let matcher = glob.compile_matcher();

        let root_path = glob_root(ctx, args.path.as_deref());
        // 并行 walker（rg 默认同构）：大树上 Windows 单线程 FindNextFile 的
        // µs 级条目成本 × 15 万条目就是分钟级——必须吃满多核。
        let limit = WalkLimit::from_ctx(ctx);
        let root = Arc::new(root_path);
        let matcher = Arc::new(matcher);
        let collected: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let budget_hit = Arc::new(AtomicBool::new(false));
        let deadline_hit = Arc::new(AtomicBool::new(false));
        let cancelled_hit = Arc::new(AtomicBool::new(false));
        {
            let walker = ignore::WalkBuilder::new(root.as_path())
                // rg --files 默认：跳过 hidden + gitignored + parent 忽略规则；
                // require_git(false)：非 git 仓库目录同样应用 .gitignore（对齐 rg）。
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
                    // 统一 `/` 分隔（globset 按 `/` 匹配；Windows 下 Path 是 `\`）。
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
        // 并行下预算可能轻微超收（多 worker 同时 push），统一裁到上限。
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
    let normalized = crate::permission::normalize_lexically(&root);
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

fn glob_error(message: impl Into<String>) -> ToolExecutionError {
    ToolExecutionError::Recoverable(ToolError::new(ToolErrorKind::Execution, message))
}

// ── Registration ──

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
            permission_level: crate::permission::PermissionLevel::ReadOnly,
            sandbox: crate::tool_api::SandboxMode::Main,
            sandbox_spec: crate::tool_api::SandboxSpec::workspace_write(root.to_path_buf()),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: crate::tool_api::CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: crate::tool_api::ToolCallSource::Model,
        }
    }

    fn parse_args(args: serde_json::Value) -> GlobArgs {
        serde_json::from_value(args).expect("valid glob args")
    }

    #[allow(clippy::result_large_err)] // ToolExecutionError is the frozen typed boundary.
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

    fn lines(output: &GlobOutput) -> Vec<String> {
        output.model_text().lines().map(String::from).collect()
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
        let list = lines(&output);
        assert!(list.contains(&"src/a.rs".to_string()));
        assert!(list.contains(&"src/sub/b.rs".to_string()));
        // `*` 不跨 `/`：单星不匹配子目录。
        let single =
            run(dir.path(), serde_json::json!({ "pattern": "src/*.rs" })).expect("glob succeeds");
        let single_list = lines(&single);
        assert!(single_list.contains(&"src/a.rs".to_string()));
        assert!(!single_list.contains(&"src/sub/b.rs".to_string()));
    }

    #[test]
    fn glob_skips_hidden_and_gitignored() {
        let dir = fixture();
        fs::write(dir.path().join(".gitignore"), "data.txt\n").expect("gitignore");
        let output =
            run(dir.path(), serde_json::json!({ "pattern": "**/*" })).expect("glob succeeds");
        let list = lines(&output);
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
        let list = lines(&output);
        assert!(list.contains(&"crates/qaqh-a/src/lib.rs".to_string()));
        assert!(!list.contains(&"README.md".to_string()));
    }

    #[test]
    fn glob_empty_path_anchors_to_session_workspace() {
        let dir = fixture();
        let tool_ctx = ctx(dir.path());

        // No `path` argument at all → search the explicit session workspace.
        let output = GlobTool
            .execute(
                &tool_ctx,
                parse_args(serde_json::json!({ "pattern": "src/a.rs" })),
            )
            .expect("glob succeeds");
        assert!(
            lines(&output).contains(&"src/a.rs".to_string()),
            "empty path must search the session workspace"
        );

        // Explicit relative path still resolves against the workspace;
        // results are printed relative to the search root.
        let relative = GlobTool
            .execute(
                &tool_ctx,
                parse_args(serde_json::json!({ "pattern": "a.rs", "path": "src" })),
            )
            .expect("glob succeeds");
        assert!(lines(&relative).contains(&"a.rs".to_string()));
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

        let missing = GlobTool
            .execute(&ctx(dir.path()), parse_args(serde_json::json!({})))
            .expect_err("missing pattern must error");
        assert_eq!(error_code(missing), "execution");

        let none = run(dir.path(), serde_json::json!({ "pattern": "*.toml" }))
            .expect("empty match is success");
        assert!(
            lines(&none)
                .iter()
                .any(|line| line.contains("no files match"))
        );
    }

    #[test]
    fn glob_is_read_only_under_permission_engine() {
        // 权限引擎必须把 glob（descriptor 声明 ReadOnly）视为只读：Level 2 自动批准。
        use crate::permission::{PermissionDecision, PermissionLevel, needs_permission};
        let ws = std::env::temp_dir().join("qaqh-glob-perm");
        let decision = needs_permission(
            PermissionLevel::ReadOnly,
            "glob",
            &serde_json::json!({ "pattern": "**/*.rs" }),
            &ws,
            &Default::default(),
            crate::permission::ToolCategory::Read,
        );
        assert!(matches!(decision, PermissionDecision::AutoApprove));
    }

    #[test]
    fn glob_respects_max_results() {
        let dir = fixture();
        let output = run(
            dir.path(),
            serde_json::json!({ "pattern": "**/*", "max_results": 2 }),
        )
        .expect("glob succeeds");
        let text = output.model_text();
        assert!(text.contains("truncated"));
        let path_lines = text.lines().filter(|line| !line.starts_with("...")).count();
        assert_eq!(path_lines, 2);
        assert_eq!(output.count, 2);
        assert!(output.truncated);
    }

    #[test]
    fn glob_schema_is_type_generated() {
        // v4.9 P4-4：schema 由 GlobArgs 类型生成（取代 v1 注册面 descriptor）。
        let schema = crate::tool_api::schema::schema_of::<GlobArgs>();
        assert!(
            schema["properties"]["pattern"].is_object(),
            "generated input schema must carry pattern"
        );
        assert!(
            schema["properties"]["max_results"].is_object(),
            "generated input schema must carry max_results"
        );
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    }


    /// 2026-11-17 复盘护栏：deadline/取消必须能在 walk 中途真正掐停，
    /// 返回部分结果 + INCOMPLETE 提示，而不是无限跑或谎报 "no files match"。
    #[test]
    fn glob_stops_at_deadline_and_cancellation() {
        let dir = fixture();

        let mut tool_ctx = ctx(dir.path());
        tool_ctx.timeout = Duration::from_nanos(1);
        let output = GlobTool
            .execute(&tool_ctx, parse_args(serde_json::json!({ "pattern": "**/*" })))
            .expect("deadline stop is a partial result, not an error");
        assert!(output.deadline_hit, "1ns deadline must trip");
        assert!(output.model_text().contains("deadline"));
        assert!(!output.model_text().contains("no files match"));

        let tool_ctx = ctx(dir.path());
        tool_ctx.cancellation.cancel();
        let output = GlobTool
            .execute(&tool_ctx, parse_args(serde_json::json!({ "pattern": "**/*" })))
            .expect("cancelled stop is a partial result, not an error");
        assert!(output.cancelled_hit);
        assert!(output.model_text().contains("cancelled"));
    }
}
