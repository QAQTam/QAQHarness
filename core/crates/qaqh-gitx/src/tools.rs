
use std::path::{Path, PathBuf};
use std::sync::Arc;

use qaqh_tool_core::tool_api::{
    ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::GitxError;
use crate::wire::{
    GitxWorktreeCreateResult, GitxWorktreeListResult, GitxWorktreeRemoveResult,
    GitxWorktreeUnbindResult, WorktreeBindingView, WorktreeCreateParams,
};
use crate::WorktreeManager;

pub trait GitxHost: Send + Sync {

    fn source_workspace(&self, session_id: &str) -> Option<PathBuf>;
}

fn gitx_error(code: &'static str, message: impl Into<String>) -> ToolExecutionError {
    let kind = match code {
        "host_unavailable" | "workspace_unbound" => ToolErrorKind::Unavailable,
        "bind_conflict" | "dirty_worktree" | "switch_busy" => ToolErrorKind::Conflict,
        "not_owner" => ToolErrorKind::PermissionDenied,
        "not_managed" => ToolErrorKind::NotFound,
        "invalid_branch" => ToolErrorKind::InvalidArguments,
        _ => ToolErrorKind::Execution,
    };
    let mut error = ToolError::new(kind, message).with_hint(hint_for(code));
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    ToolExecutionError::Recoverable(error)
}

fn hint_for(code: &str) -> &'static str {
    match code {
        "bind_conflict" => {
            "a session holds at most one worktree: call worktree_unbind first, or pick a free worktree"
        }
        "dirty_worktree" => "commit or discard the worktree changes, or retry with force=true",
        "not_owner" => "only the owning session may remove this worktree",
        "not_managed" => "call worktree_list to get valid worktree ids",
        "invalid_branch" => "use a valid git branch name that does not exist yet",
        "not_a_repository" => "the session workspace is not inside a git repository",
        "host_unavailable" => "the daemon must install the gitx host at startup",
        "workspace_unbound" => "attach the session to a project workspace first",
        "switch_busy" => "retry after the current turn finishes",
        _ => "check the workspace git state and retry",
    }
}

fn engine_error(operation: &'static str, error: GitxError) -> ToolExecutionError {
    let (code, message) = match &error {
        GitxError::Git { command, stderr } => (
            "git_failed",
            format!("{operation}: git `{command}` failed: {stderr}"),
        ),
        GitxError::GitUnavailable => (
            "git_unavailable",
            format!("{operation}: git executable not found on PATH"),
        ),
        GitxError::Io(inner) => ("gitx_io", format!("{operation}: io: {inner}")),
        GitxError::Json(inner) => (
            "gitx_registry",
            format!("{operation}: registry json: {inner}"),
        ),
        GitxError::NotARepository(path) => (
            "not_a_repository",
            format!("{operation}: not a git repository: {path}"),
        ),
        GitxError::InvalidBranch(name) => (
            "invalid_branch",
            format!("{operation}: invalid branch name `{name}`"),
        ),
        GitxError::DirtyWorktree(id) => (
            "dirty_worktree",
            format!("{operation}: worktree `{id}` has uncommitted changes"),
        ),
        GitxError::NotManaged(id) => (
            "not_managed",
            format!("{operation}: worktree `{id}` is not managed by this registry"),
        ),
        GitxError::OwnerConflict(id, owner) => (
            "bind_conflict",
            format!("{operation}: worktree `{id}` is already bound to session `{owner}`"),
        ),
        GitxError::NotOwner(id, session) => (
            "not_owner",
            format!("{operation}: session `{session}` does not own worktree `{id}`"),
        ),
        GitxError::EmptyIndex => (
            "empty_index",
            format!("{operation}: nothing staged to commit"),
        ),
        GitxError::Timeout {
            command,
            timeout_secs,
        } => (
            "git_timeout",
            format!("{operation}: git `{command}` timed out after {timeout_secs}s"),
        ),
        GitxError::Cancelled(command) => (
            "git_cancelled",
            format!("{operation}: git `{command}` cancelled"),
        ),
        GitxError::GrantStore(reason) => (
            "grant_store_error",
            format!("{operation}: grant store error: {reason}"),
        ),
        GitxError::LockConflict(detail) => (
            "git_lock_conflict",
            format!("{operation}: repository lock conflict: {detail}"),
        ),
    };
    gitx_error(code, message)
}

fn resolve_source(
    host: &dyn GitxHost,
    ctx: &ToolCallContext,
) -> Result<PathBuf, ToolExecutionError> {
    host.source_workspace(&ctx.session_id).ok_or_else(|| {
        gitx_error(
            "workspace_unbound",
            format!(
                "session {} has no bound workspace; worktree tools need a project directory",
                ctx.session_id
            ),
        )
    })
}

fn ensure_switchable(ctx: &ToolCallContext) -> Result<(), ToolExecutionError> {
    if ctx.cancellation.is_cancelled() {
        return Err(gitx_error(
            "switch_busy",
            "turn is being cancelled; the worktree switch was rejected",
        ));
    }
    Ok(())
}

pub(crate) fn list_worktrees(
    source: &Path,
) -> Result<GitxWorktreeListResult, ToolExecutionError> {
    let manager = WorktreeManager::new(source);
    let worktrees = manager
        .list()
        .map_err(|error| engine_error("worktree_list", error))?;
    let unmanaged_paths = manager
        .list_unmanaged()
        .map_err(|error| engine_error("worktree_list", error))?
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    Ok(GitxWorktreeListResult {
        worktrees,
        unmanaged_paths,
    })
}

pub(crate) fn create_worktree(
    source: &Path,
    branch_name: &str,
    base_ref: Option<&str>,
    attach_session: Option<&str>,
) -> Result<GitxWorktreeCreateResult, ToolExecutionError> {
    let manager = WorktreeManager::new(source);

    if let Some(session_id) = attach_session
        && manager
            .record_for_session(session_id)
            .map_err(|error| engine_error("worktree_create", error))?
            .is_some()
    {
        return Err(gitx_error(
            "bind_conflict",
            format!(
                "worktree_create: session {session_id} is already bound to a worktree (unbind first)"
            ),
        ));
    }
    let params = WorktreeCreateParams {
        branch_name: branch_name.to_string(),
        base_ref: base_ref.map(str::to_string),
        attach: attach_session.is_some(),
    };
    let worktree = manager
        .create(&params, attach_session)
        .map_err(|error| engine_error("worktree_create", error))?;
    let binding = match attach_session {
        None => None,
        Some(session_id) => Some(binding_view(
            manager
                .bind(&worktree.id, session_id)
                .map_err(|error| engine_error("worktree_create", error))?,
        )),
    };
    Ok(GitxWorktreeCreateResult { worktree, binding })
}

pub(crate) fn bind_worktree(
    source: &Path,
    worktree_id: &str,
    session_id: &str,
) -> Result<WorktreeBindingView, ToolExecutionError> {
    let manager = WorktreeManager::new(source);
    if let Some(existing) = manager
        .record_for_session(session_id)
        .map_err(|error| engine_error("worktree_bind", error))?
    {
        return Err(gitx_error(
            "bind_conflict",
            format!(
                "worktree_bind: session {session_id} is already bound to {} (unbind first)",
                existing.path.display()
            ),
        ));
    }
    manager
        .bind(worktree_id, session_id)
        .map_err(|error| engine_error("worktree_bind", error))
        .map(binding_view)
}

pub(crate) fn unbind_worktree(
    source: &Path,
    session_id: &str,
) -> Result<GitxWorktreeUnbindResult, ToolExecutionError> {
    let manager = WorktreeManager::new(source);
    let Some(record) = manager
        .record_for_session(session_id)
        .map_err(|error| engine_error("worktree_unbind", error))?
    else {
        return Ok(GitxWorktreeUnbindResult { unbound: false });
    };
    manager
        .unbind(&record.id, session_id)
        .map_err(|error| engine_error("worktree_unbind", error))?;
    Ok(GitxWorktreeUnbindResult { unbound: true })
}

pub(crate) fn remove_worktree(
    source: &Path,
    worktree_id: &str,
    force: bool,
    requestor_session: Option<&str>,
) -> Result<GitxWorktreeRemoveResult, ToolExecutionError> {
    WorktreeManager::new(source)
        .remove(worktree_id, force, requestor_session)
        .map_err(|error| engine_error("worktree_remove", error))?;
    Ok(GitxWorktreeRemoveResult { removed: true })
}

fn binding_view(bound: crate::WorktreeBinding) -> WorktreeBindingView {
    WorktreeBindingView {
        worktree_root: bound.worktree_root.to_string_lossy().into_owned(),
        source_root: bound.source_root.to_string_lossy().into_owned(),
        branch: bound.branch,
        head_sha: bound.head_sha,
        owner_session_id: bound.owner_session_id,
    }
}

/// 结果包装：`result` 即 `gitx.*` 契约 JSON（`qaqh.ringing.gitx/v1` 形状）。
#[derive(Debug, Serialize, JsonSchema)]
pub struct WorktreeListToolOutput {
    pub result: GitxWorktreeListResult,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WorktreeCreateToolOutput {
    pub result: GitxWorktreeCreateResult,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WorktreeBindToolOutput {
    pub binding: WorktreeBindingView,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WorktreeUnbindToolOutput {
    pub result: GitxWorktreeUnbindResult,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct WorktreeRemoveToolOutput {
    pub result: GitxWorktreeRemoveResult,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeListArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCreateArgs {
    /// New branch name to create and check out (must not exist yet).
    branch_name: String,
    /// Base commit-ish for the new branch (default: HEAD).
    #[serde(default)]
    base_ref: Option<String>,
    /// Bind THIS session to the new worktree immediately (default false).
    #[serde(default)]
    attach: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeBindArgs {
    /// Worktree id from worktree_list.

    pub worktree_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeUnbindArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRemoveArgs {
    /// Worktree id from worktree_list.

    pub worktree_id: String,
    /// Remove even when the worktree has uncommitted changes (default false).
    #[serde(default)]
    force: bool,
}

pub struct WorktreeListTool {
    pub host: Arc<dyn GitxHost>,
}

impl WorktreeListTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        _args: WorktreeListArgs,
    ) -> Result<WorktreeListToolOutput, ToolExecutionError> {
        let source = resolve_source(&*self.host, ctx)?;
        Ok(WorktreeListToolOutput {
            result: list_worktrees(&source)?,
        })
    }
}

pub struct WorktreeCreateTool {
    pub host: Arc<dyn GitxHost>,
}

impl WorktreeCreateTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WorktreeCreateArgs,
    ) -> Result<WorktreeCreateToolOutput, ToolExecutionError> {
        let attach_session = args.attach.then_some(ctx.session_id.as_str());
        if attach_session.is_some() {
            ensure_switchable(ctx)?;
        }
        let source = resolve_source(&*self.host, ctx)?;
        Ok(WorktreeCreateToolOutput {
            result: create_worktree(
                &source,
                &args.branch_name,
                args.base_ref.as_deref(),
                attach_session,
            )?,
        })
    }
}

pub struct WorktreeBindTool {
    pub host: Arc<dyn GitxHost>,
}

impl WorktreeBindTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WorktreeBindArgs,
    ) -> Result<WorktreeBindToolOutput, ToolExecutionError> {
        ensure_switchable(ctx)?;
        let source = resolve_source(&*self.host, ctx)?;
        Ok(WorktreeBindToolOutput {
            binding: bind_worktree(&source, &args.worktree_id, &ctx.session_id)?,
        })
    }
}

pub struct WorktreeUnbindTool {
    pub host: Arc<dyn GitxHost>,
}

impl WorktreeUnbindTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        _args: WorktreeUnbindArgs,
    ) -> Result<WorktreeUnbindToolOutput, ToolExecutionError> {
        ensure_switchable(ctx)?;
        let source = resolve_source(&*self.host, ctx)?;
        Ok(WorktreeUnbindToolOutput {
            result: unbind_worktree(&source, &ctx.session_id)?,
        })
    }
}

pub struct WorktreeRemoveTool {
    pub host: Arc<dyn GitxHost>,
}

impl WorktreeRemoveTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WorktreeRemoveArgs,
    ) -> Result<WorktreeRemoveToolOutput, ToolExecutionError> {
        ensure_switchable(ctx)?;
        let source = resolve_source(&*self.host, ctx)?;
        Ok(WorktreeRemoveToolOutput {
            result: remove_worktree(&source, &args.worktree_id, args.force, Some(&ctx.session_id))?,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::process::Command;
    use std::time::Duration;
    use tempfile::TempDir;

    fn init_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".gitignore"), ".qaqh/\n").unwrap();
        for args in [
            ["init", "-b", "main"],
            ["config", "user.name", "qaqh-test"],
            ["config", "user.email", "qaqh-test@example.com"],
        ] {
            let status = Command::new("git").current_dir(root).args(args).status().unwrap();
            assert!(status.success());
        }
        std::fs::write(root.join("README.md"), "hello\n").unwrap();
        let status = Command::new("git")
            .current_dir(root)
            .args(["add", "."])
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .current_dir(root)
            .args(["commit", "-m", "init"])
            .status()
            .unwrap();
        assert!(status.success());
        dir
    }

    struct TestHost;

    impl GitxHost for TestHost {
        fn source_workspace(&self, session_id: &str) -> Option<PathBuf> {
            if session_id == "ses-empty" {
                None
            } else {
                Some(PathBuf::from("D:/qaqh-gitx-test/nonexistent-root"))
            }
        }
    }

    fn test_host() -> Arc<dyn GitxHost> {
        Arc::new(TestHost)
    }

    fn detail_of(error: ToolExecutionError) -> String {
        match error {
            ToolExecutionError::Recoverable(inner) => inner.detail,
            ToolExecutionError::Fatal(_) => "fatal".to_string(),
        }
    }

    fn model_ctx(session_id: &str, cancellation: qaqh_tool_core::tool_api::CancellationToken) -> ToolCallContext {
        ToolCallContext {
            call_id: "call_1".to_owned(),
            session_id: session_id.to_owned(),
            workspace_root: PathBuf::from("D:/qaqh-gitx-test/nonexistent-root"),
            permission_level: qaqh_config_schema::policy::PermissionLevel::WorkspaceWrite,
            sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
            sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::disabled(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation,
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        }
    }

    #[test]
    fn create_list_bind_conflict_unbind_round_trip() {
        let repo = init_repo();
        let source = repo.path();

        let created = create_worktree(source, "feature/auth", None, None).unwrap();
        assert!(created.binding.is_none());
        let listed = list_worktrees(source).unwrap();
        assert_eq!(listed.worktrees.len(), 1);
        assert!(listed.worktrees[0].owner_session_id.is_none());
        assert!(listed.unmanaged_paths.is_empty());

        let binding =
            bind_worktree(source, &created.worktree.id, "ses-a").unwrap();
        assert_eq!(binding.branch, "feature/auth");
        assert_eq!(binding.owner_session_id, "ses-a");
        assert!(matches!(
            bind_worktree(source, &created.worktree.id, "ses-b"),
            Err(ToolExecutionError::Recoverable(error)) if error.detail.contains("already bound")
        ));

        let second = create_worktree(source, "feature/second", None, None).unwrap();
        assert!(matches!(
            bind_worktree(source, &second.worktree.id, "ses-a"),
            Err(ToolExecutionError::Recoverable(error)) if error.detail.contains("unbind first")
        ));

        let unbound = unbind_worktree(source, "ses-a").unwrap();
        assert!(unbound.unbound);
        let unbound_again = unbind_worktree(source, "ses-a").unwrap();
        assert!(!unbound_again.unbound);
    }

    #[test]
    fn create_attach_is_rejected_while_session_is_bound() {
        let repo = init_repo();
        let source = repo.path();

        let first = create_worktree(source, "feature/first", None, Some("ses-1")).unwrap();
        assert!(first.binding.is_some(), "attach=true 必须回传绑定视图");

        assert!(matches!(
            create_worktree(source, "feature/second", None, Some("ses-1")),
            Err(ToolExecutionError::Recoverable(error)) if error.detail.contains("already bound")
        ));
        let listed = list_worktrees(source).unwrap();
        assert_eq!(listed.worktrees.len(), 1, "拒绝的 create 不得留下半成品");
    }

    #[test]
    fn remove_enforces_owner_and_dirty_semantics() {
        let repo = init_repo();
        let source = repo.path();

        let created = create_worktree(source, "feature/temp", None, Some("ses-1")).unwrap();

        assert!(matches!(
            remove_worktree(source, &created.worktree.id, false, Some("ses-2")),
            Err(ToolExecutionError::Recoverable(error)) if error.detail.contains("does not own")
        ));

        std::fs::write(
            Path::new(&created.worktree.path).join("wip.txt"),
            "wip\n",
        )
        .unwrap();
        assert!(matches!(
            remove_worktree(source, &created.worktree.id, false, Some("ses-1")),
            Err(ToolExecutionError::Recoverable(error)) if error.detail.contains("uncommitted")
        ));

        let removed = remove_worktree(source, &created.worktree.id, true, Some("ses-1")).unwrap();
        assert!(removed.removed);
        assert!(!Path::new(&created.worktree.path).exists());
    }

    #[test]
    fn tools_fail_closed_without_host_or_workspace() {
        let ctx = model_ctx("ses-empty", qaqh_tool_core::tool_api::CancellationToken::new());
        let error = WorktreeListTool { host: test_host() }
            .execute(&ctx, WorktreeListArgs {})
            .expect_err("empty host mapping must fail");
        assert!(detail_of(error).contains("no bound workspace"));
    }

    #[test]
    fn switch_is_rejected_when_turn_is_cancelled() {
        let token = qaqh_tool_core::tool_api::CancellationToken::new();
        token.cancel();
        let ctx = model_ctx("ses-x", token);

        for (name, error) in [
            (
                "bind",
                WorktreeBindTool { host: test_host() }
                    .execute(&ctx, WorktreeBindArgs { worktree_id: "w".to_string() })
                    .expect_err("cancelled turn must reject bind"),
            ),
            (
                "unbind",
                WorktreeUnbindTool { host: test_host() }
                    .execute(&ctx, WorktreeUnbindArgs {})
                    .expect_err("cancelled turn must reject unbind"),
            ),
            (
                "create",
                WorktreeCreateTool { host: test_host() }
                    .execute(&ctx, WorktreeCreateArgs {
                        branch_name: "feature/x".to_string(),
                        base_ref: None,
                        attach: true,
                    })
                    .expect_err("cancelled turn must reject attach"),
            ),
            (
                "remove",
                WorktreeRemoveTool { host: test_host() }
                    .execute(&ctx, WorktreeRemoveArgs { worktree_id: "w".to_string(), force: false })
                    .expect_err("cancelled turn must reject remove"),
            ),
        ] {
            let detail = detail_of(error);
            assert!(detail.contains("cancelled"), "{name}: {detail}");
        }
    }
}
