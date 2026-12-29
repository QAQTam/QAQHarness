
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use qaqh_protocol::{
    ActivityState, ErrorCode, GitBlameInfo, GitBranchView, GitStatus, GitUnpushedCommit,
    GitxRequest, GitxResponse, RpcError, SessionId, WorktreeView,
};
use qaqh_gitx::{GitxError, WorktreeManager};
use qaqh_session::db::{DbError, sessions, workspace};

use super::bad_request;
use super::internal;
use super::{CallContext, RealBackend};

pub(super) fn ensure_session_idle(backend: &RealBackend, session_id: &str) -> Result<(), RpcError> {
    let (_, activities) = backend.service.activity_snapshot();
    let busy = activities.iter().any(|activity| {
        activity.session_id == session_id
            && matches!(
                activity.state,
                ActivityState::Running | ActivityState::WaitingUser | ActivityState::Cancelling
            )
    });
    if busy {
        return Err(RpcError {
            code: ErrorCode::Conflict,
            message: format!("session {session_id} has an active turn; wait for it to finish"),
            retryable: true,
        });
    }
    Ok(())
}

pub(super) async fn handle(
    backend: &RealBackend,
    context: &CallContext,
    request: GitxRequest,
) -> Result<GitxResponse, RpcError> {
    match request {
        GitxRequest::Status { session_id } => {
            backend.session_for(context, &session_id).await?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();

            let status = tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root).status().map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx status task: {error}")))??;
            Ok(GitxResponse::Status(map_status(status)))
        }
        GitxRequest::Diff { session_id, path } => {
            backend.session_for(context, &session_id).await?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();

            let diff = tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root)
                    .diff(path.as_deref())
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx diff task: {error}")))??;
            Ok(GitxResponse::Diff(
                backend.content_ref_for_text(&session_id, diff).await?,
            ))
        }
        GitxRequest::Commit {
            session_id,
            message,
        } => {
            context.identity.require_owner("Gitx::Commit")?;
            backend.session_for(context, &session_id).await?;
            if message.trim().is_empty() {
                return Err(bad_request("commit message must not be empty"));
            }
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();

            let commit = tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root)
                    .commit(&message)
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx commit task: {error}")))??;
            Ok(GitxResponse::Committed { commit })
        }
        GitxRequest::Worktrees { session_id } => {
            context.identity.require_owner("Gitx::Worktrees")?;
            if let Some(sid) = session_id.as_ref() {
                backend.session_for(context, sid).await?;
            }
            let service = backend.service.clone();
            let scoped_sid = session_id.map(|s| s.as_str().to_string());

            let worktrees = tokio::task::spawn_blocking(move || match scoped_sid {
                Some(session) => {
                    let root = super::workspace::source_session_workspace(&service, &session)
                        .map_err(bad_request)?;
                    list_worktrees_in_roots(vec![root])
                }
                None => list_worktrees(&service),
            })
            .await
            .map_err(|error| internal(format!("gitx worktrees task: {error}")))??;
            Ok(GitxResponse::Worktrees(worktrees))
        }
        GitxRequest::Branches { session_id } => {
            backend.session_for(context, &session_id).await?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();

            let branches = tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                list_branches_in_root(&root)
            })
            .await
            .map_err(|error| internal(format!("gitx branches task: {error}")))??;
            Ok(GitxResponse::Branches(branches))
        }
        GitxRequest::CheckoutBranch { session_id, branch } => {
            context.identity.require_owner("Gitx::CheckoutBranch")?;
            backend.session_for(context, &session_id).await?;
            ensure_session_idle(backend, session_id.as_str())?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();
            let target = branch.trim().to_string();
            if target.is_empty() {
                return Err(bad_request("branch name must not be empty"));
            }
            let target_for_task = target.clone();
            tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root)
                    .checkout_branch(&target_for_task)
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx checkout task: {error}")))??;
            Ok(GitxResponse::BranchCheckedOut { branch: target })
        }
        GitxRequest::WorktreeCreate {
            session_id,
            branch_name,
            base_ref,
            create_branch,
            attach,
        } => {
            context.identity.require_owner("Gitx::WorktreeCreate")?;
            backend.session_for(context, &session_id).await?;
            if attach {
                ensure_session_idle(backend, session_id.as_str())?;
            }
            let branch_name = branch_name.trim().to_string();
            if branch_name.is_empty() {
                return Err(bad_request("branch name must not be empty"));
            }
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();
            let created = tokio::task::spawn_blocking(move || {
                let root = super::workspace::source_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                let manager = WorktreeManager::new(root);
                if attach
                    && manager
                        .record_for_session(&session)
                        .map_err(map_gitx_error)?
                        .is_some()
                {
                    return Err(RpcError {
                        code: ErrorCode::Conflict,
                        message: format!(
                            "session {session} is already bound to a worktree (unbind first)"
                        ),
                        retryable: false,
                    });
                }
                manager
                    .create_for_branch(
                        &branch_name,
                        base_ref.as_deref(),
                        create_branch,
                        attach.then_some(session.as_str()),
                    )
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx worktree create task: {error}")))??;
            Ok(GitxResponse::WorktreeCreated(map_worktree(created)?))
        }
        GitxRequest::WorktreeBind {
            session_id,
            worktree_id,
        } => {
            context.identity.require_owner("Gitx::WorktreeBind")?;
            backend.session_for(context, &session_id).await?;
            ensure_session_idle(backend, session_id.as_str())?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();
            let bound = tokio::task::spawn_blocking(move || {
                let root = super::workspace::source_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                let manager = WorktreeManager::new(root);
                if let Some(existing) = manager
                    .record_for_session(&session)
                    .map_err(map_gitx_error)?
                    && existing.id != worktree_id
                {
                    return Err(RpcError {
                        code: ErrorCode::Conflict,
                        message: format!(
                            "session {session} is already bound to {} (unbind first)",
                            existing.path.display()
                        ),
                        retryable: false,
                    });
                }
                manager
                    .bind(&worktree_id, &session)
                    .map_err(map_gitx_error)?;
                let record = manager
                    .list()
                    .map_err(map_gitx_error)?
                    .into_iter()
                    .find(|item| item.id == worktree_id)
                    .ok_or_else(|| internal("bound worktree missing from registry"))?;
                Ok::<_, RpcError>(record)
            })
            .await
            .map_err(|error| internal(format!("gitx worktree bind task: {error}")))??;
            Ok(GitxResponse::WorktreeBound(map_worktree(bound)?))
        }
        GitxRequest::WorktreeUnbind { session_id } => {
            context.identity.require_owner("Gitx::WorktreeUnbind")?;
            backend.session_for(context, &session_id).await?;
            ensure_session_idle(backend, session_id.as_str())?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();
            let unbound = tokio::task::spawn_blocking(move || {
                let root = super::workspace::source_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                let manager = WorktreeManager::new(root);
                let Some(record) = manager
                    .record_for_session(&session)
                    .map_err(map_gitx_error)?
                else {
                    return Ok::<_, RpcError>(false);
                };
                manager
                    .unbind(&record.id, &session)
                    .map_err(map_gitx_error)?;
                Ok(true)
            })
            .await
            .map_err(|error| internal(format!("gitx worktree unbind task: {error}")))??;
            Ok(GitxResponse::WorktreeUnbound { unbound })
        }
        GitxRequest::WorktreeRemove {
            session_id,
            worktree_id,
            force,
        } => {
            context.identity.require_owner("Gitx::WorktreeRemove")?;
            backend.session_for(context, &session_id).await?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();
            tokio::task::spawn_blocking(move || {
                let root = super::workspace::source_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root)
                    .remove(&worktree_id, force, Some(&session))
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx worktree remove task: {error}")))??;
            Ok(GitxResponse::WorktreeRemoved)
        }
        GitxRequest::BlameLine {
            session_id,
            path,
            line,
        } => {
            backend.session_for(context, &session_id).await?;
            let service = backend.service.clone();
            let session = session_id.as_str().to_string();

            let blame = tokio::task::spawn_blocking(move || {
                let root = super::workspace::effective_session_workspace(&service, &session)
                    .map_err(bad_request)?;
                WorktreeManager::new(root)
                    .blame_line(&path, line)
                    .map_err(map_gitx_error)
            })
            .await
            .map_err(|error| internal(format!("gitx blame task: {error}")))??;
            Ok(GitxResponse::BlameLine(blame.map(|info| GitBlameInfo {
                commit: info.commit,
                short_commit: info.short_commit,
                author: info.author,
                committed_at_ms: info.committed_at_ms,
                summary: info.summary,
            })))
        }
        GitxRequest::Stage { session_id, paths } => {
            super::gitx_sync::handle_stage(backend, context, session_id, paths).await
        }
        GitxRequest::Unstage { session_id, paths } => {
            super::gitx_sync::handle_unstage(backend, context, session_id, paths).await
        }
        GitxRequest::CommitStaged {
            session_id,
            message,
        } => super::gitx_sync::handle_commit_staged(backend, context, session_id, message).await,
        GitxRequest::Remotes { session_id } => {
            super::gitx_sync::handle_remotes(backend, context, session_id).await
        }
        GitxRequest::Fetch {
            session_id,
            remote,
            prune,
            grant,
        } => {
            super::gitx_sync::handle_fetch(backend, context, session_id, remote, prune, grant).await
        }
        GitxRequest::Pull {
            session_id,
            remote,
            branch,
            rebase,
            grant,
        } => {
            super::gitx_sync::handle_pull(
                backend, context, session_id, remote, branch, rebase, grant,
            )
            .await
        }
        GitxRequest::Push {
            session_id,
            remote,
            branch,
            set_upstream,
            force_with_lease,
            grant,
        } => {
            super::gitx_sync::handle_push(
                backend,
                context,
                session_id,
                remote,
                branch,
                set_upstream,
                force_with_lease,
                grant,
            )
            .await
        }
        GitxRequest::AuthGrants => super::gitx_sync::handle_auth_grants(context),
        GitxRequest::SetAuthGrant {
            scope,
            provider,
            allow,
        } => super::gitx_sync::handle_set_auth_grant(context, scope, provider, allow),
        GitxRequest::RevokeAuthGrant { scope } => {
            super::gitx_sync::handle_revoke_auth_grant(context, scope)
        }
    }
}

fn list_worktrees(service: &qaqh_engine::QaqhService) -> Result<Vec<WorktreeView>, RpcError> {
    let roots = service
        .owners()
        .db()
        .read_blocking(|conn| {
            let mut roots = BTreeSet::new();
            for workspace in workspace::list(conn)? {
                if !workspace.path.is_empty() {
                    roots.insert(workspace.path);
                }
            }
            for session in sessions::list_sessions(conn, true, u32::MAX)? {
                if let Some(cwd) = session.cwd.filter(|cwd| !cwd.is_empty() && cwd != ".") {
                    roots.insert(cwd);
                }
            }
            Ok::<_, DbError>(roots.into_iter().map(PathBuf::from).collect::<Vec<_>>())
        })
        .map_err(|error| super::internal(format!("list gitx roots: {error}")))?;

    list_worktrees_in_roots(roots)
}

fn list_worktrees_in_roots(roots: Vec<PathBuf>) -> Result<Vec<WorktreeView>, RpcError> {
    let mut seen = BTreeSet::new();
    let mut worktrees = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let manager = WorktreeManager::new(&root);
        let (managed, unmanaged) = match manager.list_worktrees_detailed() {
            Ok(listed) => listed,
            Err(GitxError::NotARepository(_)) => continue,
            Err(error) => return Err(map_gitx_error(error)),
        };
        for worktree in managed {
            let key = canonical_key(Path::new(&worktree.path))
                .unwrap_or_else(|_| worktree.path.clone());
            if seen.insert(key) {
                worktrees.push(map_worktree(worktree)?);
            }
        }
        for raw in unmanaged {
            let path_str = raw.path.to_string_lossy().into_owned();
            let key = canonical_key(&raw.path).unwrap_or_else(|_| path_str.clone());
            if seen.insert(key) {
                worktrees.push(WorktreeView {
                    id: None,
                    path: path_str,
                    branch: raw.branch.unwrap_or_else(|| "HEAD".to_string()),
                    session_id: None,
                    managed: false,
                    missing_dir: !raw.path.is_dir(),
                });
            }
        }
    }
    worktrees.sort_by(|left, right| {
        right
            .managed
            .cmp(&left.managed)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(worktrees)
}

fn list_branches_in_root(root: &Path) -> Result<Vec<GitBranchView>, RpcError> {
    let manager = WorktreeManager::new(root);
    let branches = manager.list_branches().map_err(map_gitx_error)?;
    let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut checked_out_elsewhere: BTreeMap<String, String> = BTreeMap::new();
    if let Ok(list) = qaqh_gitx::git::worktree_list(root) {
        for wt in list {
            if let Some(branch) = wt.branch {
                let wt_canonical = std::fs::canonicalize(&wt.path).unwrap_or_else(|_| wt.path.clone());
                if wt_canonical != root_canonical {
                    checked_out_elsewhere.insert(branch, wt.path.to_string_lossy().into_owned());
                }
            }
        }
    }
    Ok(branches
        .into_iter()
        .map(|branch| {
            let worktree_path = checked_out_elsewhere.get(&branch.name).cloned();
            GitBranchView {
                name: branch.name,
                current: branch.current,
                head_sha: branch.head_sha,
                upstream: branch.upstream,
                worktree_path,
            }
        })
        .collect())
}

fn map_status(status: qaqh_gitx::GitStatusSnapshot) -> GitStatus {
    GitStatus {
        branch: status.branch.unwrap_or_else(|| {
            if status.detached {
                "HEAD".to_string()
            } else {
                "unknown".to_string()
            }
        }),
        head_sha: status.head_sha,
        detached: status.detached,
        upstream: status.upstream,
        dirty: !status.files.is_empty(),
        ahead: status.ahead,
        behind: status.behind,
        files: status.files,
        unpushed: status
            .unpushed
            .into_iter()
            .map(|commit| GitUnpushedCommit {
                hash: commit.hash,
                subject: commit.subject,
            })
            .collect(),
    }
}

fn canonical_key(path: &Path) -> Result<String, RpcError> {
    std::fs::canonicalize(path)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| {
            super::internal(format!("canonicalize worktree {}: {error}", path.display()))
        })
}

fn map_worktree(worktree: qaqh_gitx::ManagedWorktreeRecord) -> Result<WorktreeView, RpcError> {
    let session_id = worktree
        .owner_session_id
        .map(|id| {
            SessionId::new(id)
                .map_err(|error| bad_request(format!("invalid worktree session id: {error}")))
        })
        .transpose()?;
    Ok(WorktreeView {
        id: Some(worktree.id),
        path: worktree.path,
        branch: worktree.branch,
        session_id,
        managed: true,
        missing_dir: worktree.missing_dir,
    })
}

pub(super) fn map_gitx_error(error: GitxError) -> RpcError {
    if let Some(mapped) = super::gitx_sync::map_stage1_error(&error) {
        return mapped;
    }
    match &error {
        GitxError::Io(io)
            if io.kind() == std::io::ErrorKind::InvalidInput
                || io.kind() == std::io::ErrorKind::NotFound =>
        {
            bad_request(error.to_string())
        }
        GitxError::InvalidBranch(_)
        | GitxError::DirtyWorktree(_)
        | GitxError::NotManaged(_)
        | GitxError::NotARepository(_)
        | GitxError::GitUnavailable => bad_request(error.to_string()),
        GitxError::OwnerConflict(_, _) => RpcError {
            code: ErrorCode::Conflict,
            message: error.to_string(),
            retryable: false,
        },
        GitxError::NotOwner(_, _) => RpcError {
            code: ErrorCode::PermissionDenied,
            message: error.to_string(),
            retryable: false,
        },
        _ => super::internal(format!("gitx operation failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::process::Command;

    use super::*;

    #[test]
    fn list_worktrees_skips_missing_and_non_git_directories() {
        let repo = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(repo.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success(),
                "git {args:?} failed"
            );
        };
        run(&["init", "-q"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        std::fs::write(repo.path().join("README.md"), "hi\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-q", "-m", "init"]);

        WorktreeManager::new(repo.path())
            .create(
                &qaqh_gitx::WorktreeCreateParams {
                    branch_name: "wt-1".to_string(),
                    base_ref: None,
                    attach: false,
                },
                None,
            )
            .unwrap();
        let plain = tempfile::tempdir().unwrap();
        let missing = repo.path().join("deleted");

        let worktrees = list_worktrees_in_roots(vec![
            missing,
            plain.path().to_path_buf(),
            repo.path().to_path_buf(),
        ])
        .unwrap();
        assert_eq!(worktrees.len(), 1);
        assert!(worktrees[0].managed && worktrees[0].id.is_some());

        let manual = repo.path().join(".qaqh").join("worktree").join("manual-wt");
        assert!(
            Command::new("git")
                .current_dir(repo.path())
                .args(["worktree", "add", "-b", "manual-branch"])
                .arg(&manual)
                .status()
                .unwrap()
                .success()
        );
        let both = list_worktrees_in_roots(vec![repo.path().to_path_buf()]).unwrap();
        assert_eq!(both.len(), 2);
        assert!(both[0].managed && both[0].id.is_some());
        assert!(!both[1].managed && both[1].id.is_none());
        assert_eq!(both[1].branch, "manual-branch");

        let branches = list_branches_in_root(repo.path()).unwrap();
        let wt_branch = branches.iter().find(|b| b.name == "wt-1").unwrap();
        assert!(wt_branch.worktree_path.is_some());
        let current_branch = branches.iter().find(|b| b.current).unwrap();
        assert!(current_branch.worktree_path.is_none());
    }

    #[test]
    fn map_status_preserves_files_detached_upstream_and_unpushed() {
        let snapshot = qaqh_gitx::GitStatusSnapshot {
            schema: qaqh_gitx::GITX_SCHEMA.to_string(),
            source_root: "/repo".to_string(),
            branch: None,
            head_sha: Some("deadbeefcafebabe".to_string()),
            detached: true,
            upstream: Some("origin/main".to_string()),
            ahead: Some(2),
            behind: None,
            files: vec![
                qaqh_protocol::GitFileStatus {
                    path: "src/lib.rs".to_string(),
                    index: ".".to_string(),
                    worktree: "M".to_string(),
                },
                qaqh_protocol::GitFileStatus {
                    path: "scratch.md".to_string(),
                    index: "?".to_string(),
                    worktree: "?".to_string(),
                },
            ],
            unpushed: vec![qaqh_gitx::GitUnpushedCommit {
                hash: "deadbee".to_string(),
                subject: "feat: git ui".to_string(),
            }],
        };

        let mapped = map_status(snapshot);
        assert_eq!(mapped.branch, "HEAD");
        assert!(mapped.detached);
        assert_eq!(mapped.head_sha.as_deref(), Some("deadbeefcafebabe"));
        assert_eq!(mapped.upstream.as_deref(), Some("origin/main"));
        assert!(mapped.dirty);
        assert_eq!(mapped.ahead, Some(2));
        assert_eq!(mapped.behind, None);
        assert_eq!(mapped.files.len(), 2);
        assert_eq!(mapped.files[1].index, "?");
        assert_eq!(mapped.unpushed.len(), 1);
        assert_eq!(mapped.unpushed[0].hash, "deadbee");
    }
}
