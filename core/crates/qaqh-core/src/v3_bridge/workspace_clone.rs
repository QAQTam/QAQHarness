//! `ADR-0104` Stage 3：异步可取消仓库克隆注册表与工作区注册桥接（复用单一权威 `GrantStore`）。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use qaqh_gitx::GitxError;
use qaqh_gitx::grants::GrantStore;
use qaqh_gitx::remote::{CloneProgress, clone_repo, validate_clone_url};
use qaqh_protocol::{
    DaemonEvent, GitAuthGrantMode, RpcError, WorkspaceCloneState, WorkspaceCloneView,
    WorkspaceResponse,
};
use qaqh_session::db::workspace;

use super::gitx_sync::authorize_remote_call;
use super::workspace::{map_db_error, map_entry};
use super::{CallContext, RealBackend, bad_request};

const MAX_CLONE_RECORDS: usize = 32;
const PROGRESS_THROTTLE: Duration = Duration::from_millis(500);

static CLONE_SEQ: AtomicU64 = AtomicU64::new(1);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn next_clone_id() -> String {
    let seq = CLONE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("clone-{}-{seq}", now_ms())
}

fn is_terminal(state: &WorkspaceCloneState) -> bool {
    matches!(
        state,
        WorkspaceCloneState::Succeeded { .. }
            | WorkspaceCloneState::Failed { .. }
            | WorkspaceCloneState::Cancelled
    )
}

struct CloneRecord {
    view: WorkspaceCloneView,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct CloneRegistryInner {
    records: HashMap<String, CloneRecord>,
    order: VecDeque<String>,
}

#[derive(Default)]
pub(crate) struct CloneRegistry {
    inner: Mutex<CloneRegistryInner>,
}

impl CloneRegistry {
    fn insert(&self, view: WorkspaceCloneView, cancel: Arc<AtomicBool>) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let id = view.clone_id.clone();
        guard.records.insert(id.clone(), CloneRecord { view, cancel });
        guard.order.push_back(id);
        while guard.order.len() > MAX_CLONE_RECORDS {
            let Some(pos) = guard.order.iter().position(|cid| {
                guard
                    .records
                    .get(cid)
                    .is_some_and(|rec| is_terminal(&rec.view.state))
            }) else {
                break;
            };
            if let Some(evicted) = guard.order.remove(pos) {
                guard.records.remove(&evicted);
            }
        }
    }

    fn update_state(&self, clone_id: &str, state: WorkspaceCloneState) -> Option<WorkspaceCloneView> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let rec = guard.records.get_mut(clone_id)?;
        if is_terminal(&rec.view.state) {
            return None;
        }
        rec.view.state = state;
        rec.view.updated_at_ms = now_ms();
        Some(rec.view.clone())
    }

    fn cancel(&self, clone_id: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rec) = guard.records.get(clone_id) else {
            return false;
        };
        if is_terminal(&rec.view.state) {
            return false;
        }
        rec.cancel.store(true, Ordering::Relaxed);
        true
    }

    fn list(&self) -> Vec<WorkspaceCloneView> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut out: Vec<WorkspaceCloneView> = guard
            .order
            .iter()
            .rev()
            .filter_map(|id| guard.records.get(id).map(|r| r.view.clone()))
            .collect();
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        out
    }
}

fn validate_target_dir(raw: &str) -> Result<PathBuf, RpcError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(bad_request("clone target_dir must not be empty"));
    }
    let path = PathBuf::from(trimmed);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| bad_request(format!("clone target_dir has no parent: {trimmed}")))?;
    if !parent.is_dir() {
        return Err(bad_request(format!(
            "clone parent directory does not exist: {}",
            parent.display()
        )));
    }
    if path.exists() {
        return Err(bad_request(format!(
            "clone target_dir already exists: {}",
            path.display()
        )));
    }
    Ok(path)
}

fn validate_clone_request(
    url: &str,
    target_dir: &str,
    branch: Option<&str>,
    depth: Option<u32>,
) -> Result<(qaqh_protocol::GitRemoteView, PathBuf), RpcError> {
    let remote = validate_clone_url(url).map_err(|e| bad_request(e.to_string()))?;
    let target = validate_target_dir(target_dir)?;
    if let Some(b) = branch {
        let trimmed = b.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.contains('\0') {
            return Err(bad_request(format!("invalid clone branch: {b:?}")));
        }
    }
    if depth == Some(0) {
        return Err(bad_request("clone depth must be >= 1"));
    }
    Ok((remote, target))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_clone(
    backend: &RealBackend,
    context: &CallContext,
    url: String,
    target_dir: String,
    branch: Option<String>,
    depth: Option<u32>,
    grant: GitAuthGrantMode,
) -> Result<WorkspaceResponse, RpcError> {
    context.identity.require_owner("Workspace::Clone")?;
    let (remote, target_path) =
        validate_clone_request(&url, &target_dir, branch.as_deref(), depth)?;
    let grant_store = GrantStore::default();
    let helper = match authorize_remote_call(&remote, &grant, "克隆仓库", &grant_store).await? {
        Ok(h) => h,
        Err(challenge) => return Ok(WorkspaceResponse::AuthGrantRequired(challenge)),
    };

    let clone_id = next_clone_id();
    let target_display = target_path.to_string_lossy().into_owned();
    let cancel = Arc::new(AtomicBool::new(false));
    let initial = WorkspaceCloneView {
        clone_id: clone_id.clone(),
        url: remote.fetch_url.clone(),
        target_dir: target_display.clone(),
        state: WorkspaceCloneState::Starting,
        updated_at_ms: now_ms(),
    };
    backend
        .workspace_clones
        .insert(initial.clone(), Arc::clone(&cancel));
    backend.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(initial));

    let registry = Arc::clone(&backend.workspace_clones);
    let state_bus = Arc::clone(&backend.state);
    let service = backend.service.clone();
    let cid = clone_id.clone();
    let raw_url = url.trim().to_owned();
    let target_for_task = target_path.clone();
    let branch_for_task = branch.map(|b| b.trim().to_owned());

    tokio::spawn(async move {
        let last_emit = Arc::new(Mutex::new((Option::<Instant>::None, String::new(), None::<u8>)));
        let reg_prog = Arc::clone(&registry);
        let bus_prog = Arc::clone(&state_bus);
        let cid_prog = cid.clone();
        let emit_guard = Arc::clone(&last_emit);
        let clone_url = raw_url.clone();
        let clone_target = target_for_task.clone();
        let clone_cid = cid.clone();
        let clone_cancel = Arc::clone(&cancel);

        let clone_res = tokio::task::spawn_blocking(move || {
            let cred = helper.as_ref().map(|(h, p)| (h.as_str(), p.as_path()));
            clone_repo(
                &clone_url,
                &clone_target,
                branch_for_task.as_deref(),
                depth,
                &clone_cid,
                cred,
                &clone_cancel,
                &move |progress: CloneProgress| {
                    let should_emit = {
                        let mut guard = emit_guard.lock().unwrap_or_else(|p| p.into_inner());
                        let now = Instant::now();
                        let stage_changed = guard.1 != progress.stage;
                        let finished_stage = progress.percent == Some(100) && guard.2 != Some(100);
                        let elapsed_ok = guard
                            .0
                            .is_none_or(|prev| now.saturating_duration_since(prev) >= PROGRESS_THROTTLE);
                        if stage_changed || finished_stage || elapsed_ok {
                            *guard = (Some(now), progress.stage.clone(), progress.percent);
                            true
                        } else {
                            false
                        }
                    };
                    if should_emit
                        && let Some(view) = reg_prog.update_state(
                            &cid_prog,
                            WorkspaceCloneState::Receiving {
                                percent: progress.percent,
                                stage: progress.stage,
                            },
                        )
                    {
                        bus_prog.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                    }
                },
            )
        })
        .await;

        let outcome = match clone_res {
            Ok(inner) => inner,
            Err(join_err) => {
                if let Some(view) = registry.update_state(
                    &cid,
                    WorkspaceCloneState::Failed {
                        message: format!("clone task crashed: {join_err}"),
                        retryable: true,
                    },
                ) {
                    state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                }
                return;
            }
        };

        if let Err(err) = outcome {
            let next_state = match err {
                GitxError::Cancelled(_) => WorkspaceCloneState::Cancelled,
                other => WorkspaceCloneState::Failed {
                    retryable: matches!(
                        other,
                        GitxError::Timeout { .. } | GitxError::LockConflict(_)
                    ),
                    message: other.to_string(),
                },
            };
            if let Some(view) = registry.update_state(&cid, next_state) {
                state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
            }
            return;
        }

        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_dir_all(&target_for_task);
            if let Some(view) = registry.update_state(&cid, WorkspaceCloneState::Cancelled) {
                state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
            }
            return;
        }

        if let Some(view) = registry.update_state(&cid, WorkspaceCloneState::Registering) {
            state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
        }
        let target_str = target_for_task.to_string_lossy().into_owned();
        let created = tokio::task::spawn_blocking(move || {
            service
                .owners()
                .db()
                .write_blocking(move |conn| workspace::create(conn, &target_str))
                .map_err(map_db_error)
        })
        .await;

        match created {
            Ok(Ok(meta)) => match map_entry(meta.entry(false)) {
                Ok(entry) => {
                    if let Some(view) = registry.update_state(
                        &cid,
                        WorkspaceCloneState::Succeeded { workspace: entry },
                    ) {
                        state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                    }
                    state_bus.publish_daemon_event(DaemonEvent::WorkspacesChanged);
                }
                Err(rpc_err) => {
                    if let Some(view) = registry.update_state(
                        &cid,
                        WorkspaceCloneState::Failed {
                            message: rpc_err.message,
                            retryable: false,
                        },
                    ) {
                        state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                    }
                }
            },
            Ok(Err(rpc_err)) => {
                if let Some(view) = registry.update_state(
                    &cid,
                    WorkspaceCloneState::Failed {
                        message: rpc_err.message,
                        retryable: false,
                    },
                ) {
                    state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                }
            }
            Err(join_err) => {
                if let Some(view) = registry.update_state(
                    &cid,
                    WorkspaceCloneState::Failed {
                        message: format!("workspace register task crashed: {join_err}"),
                        retryable: false,
                    },
                ) {
                    state_bus.publish_daemon_event(DaemonEvent::WorkspaceCloneUpdated(view));
                }
            }
        }
    });

    Ok(WorkspaceResponse::CloneStarted {
        clone_id,
        target_dir: target_display,
    })
}

pub(super) fn handle_cancel_clone(
    backend: &RealBackend,
    context: &CallContext,
    clone_id: &str,
) -> Result<WorkspaceResponse, RpcError> {
    context.identity.require_owner("Workspace::CancelClone")?;
    let cancelled = backend.workspace_clones.cancel(clone_id.trim());
    Ok(WorkspaceResponse::CloneCancelAck { cancelled })
}

pub(super) fn handle_list_clones(
    backend: &RealBackend,
    context: &CallContext,
) -> Result<WorkspaceResponse, RpcError> {
    context.identity.require_owner("Workspace::ListClones")?;
    Ok(WorkspaceResponse::Clones(backend.workspace_clones.list()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn validate_clone_request_blocks_bad_url_depth_and_existing_target() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("exists");
        std::fs::create_dir(&existing).unwrap();
        let missing_parent = dir.path().join("no-such-parent").join("repo");
        let fresh = dir.path().join("fresh-repo");

        assert!(
            validate_clone_request("--upload-pack=calc", &fresh.to_string_lossy(), None, None)
                .is_err()
        );
        assert!(
            validate_clone_request(
                "https://github.com/o/r.git",
                &existing.to_string_lossy(),
                None,
                None
            )
            .is_err()
        );
        assert!(
            validate_clone_request(
                "https://github.com/o/r.git",
                &missing_parent.to_string_lossy(),
                None,
                None
            )
            .is_err()
        );
        assert!(
            validate_clone_request(
                "https://github.com/o/r.git",
                &fresh.to_string_lossy(),
                None,
                Some(0)
            )
            .is_err()
        );
        let (remote, target) = validate_clone_request(
            "https://token@github.com/o/r.git",
            &fresh.to_string_lossy(),
            Some("main"),
            Some(1),
        )
        .unwrap();
        assert_eq!(remote.fetch_url, "https://github.com/o/r.git");
        assert_eq!(target, fresh);
        assert!(!fresh.exists());
    }

    #[test]
    fn clone_registry_tracks_cancel_and_ignores_terminal_updates() {
        let reg = CloneRegistry::default();
        let cancel = Arc::new(AtomicBool::new(false));
        reg.insert(
            WorkspaceCloneView {
                clone_id: "c1".into(),
                url: "https://github.com/o/r.git".into(),
                target_dir: "/tmp/r".into(),
                state: WorkspaceCloneState::Starting,
                updated_at_ms: 1,
            },
            Arc::clone(&cancel),
        );
        assert!(reg.cancel("c1"));
        assert!(cancel.load(Ordering::Relaxed));
        assert!(!reg.cancel("unknown"));
        assert!(reg.update_state("c1", WorkspaceCloneState::Cancelled).is_some());
        assert!(
            reg.update_state(
                "c1",
                WorkspaceCloneState::Receiving {
                    percent: Some(50),
                    stage: "Receiving objects".into()
                }
            )
            .is_none()
        );
        assert!(!reg.cancel("c1"));
    }
}
