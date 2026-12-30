
use std::path::{Path, PathBuf};

use qaqh_protocol::{SessionId, WorkspaceId};
use qaqh_protocol::{DaemonEvent, RpcError, WorkspaceEntry, WorkspaceRequest, WorkspaceResponse};
use qaqh_engine::QaqhService;
use qaqh_session::db::{DbError, sessions, workspace};

use super::bad_request;
use super::internal;
use super::{CallContext, RealBackend};

pub(super) async fn handle(
    backend: &RealBackend,
    context: &CallContext,
    request: WorkspaceRequest,
) -> Result<WorkspaceResponse, RpcError> {
    let mutating = request.is_mutating();
    let response = match request {
        WorkspaceRequest::List => {
            context.identity.require_owner("Workspace::List")?;
            let service = backend.service.clone();

            let entries = tokio::task::spawn_blocking(move || {
                service
                    .owners()
                    .db()
                    .read_blocking(|conn| Ok::<_, DbError>(workspace::list_entries(conn)?))
                    .map_err(map_db_error)?
                    .into_iter()
                    .map(map_entry)
                    .collect::<Result<Vec<_>, _>>()
            })
            .await
            .map_err(|error| internal(format!("workspace list task: {error}")))??;
            Ok(WorkspaceResponse::List(entries))
        }
        WorkspaceRequest::Create { path } => {
            context.identity.require_owner("Workspace::Create")?;
            let path = path.trim().to_string();
            if path.is_empty() {
                return Err(bad_request("workspace path must not be empty"));
            }
            let service = backend.service.clone();
            let created = tokio::task::spawn_blocking(move || {
                service
                    .owners()
                    .db()
                    .write_blocking(move |conn| workspace::create(conn, &path))
                    .map_err(map_db_error)
            })
            .await
            .map_err(|error| internal(format!("workspace create task: {error}")))??;
            Ok(WorkspaceResponse::Created(map_entry(created.entry(false))?))
        }
        WorkspaceRequest::Rename {
            workspace_id,
            title,
        } => {
            context.identity.require_owner("Workspace::Rename")?;
            let title = title.trim().to_string();
            if title.is_empty() {
                return Err(bad_request("workspace title must not be empty"));
            }
            let workspace_id = workspace_id.as_str().to_string();
            let service = backend.service.clone();
            tokio::task::spawn_blocking(move || {
                service
                    .owners()
                    .db()
                    .write_blocking(move |conn| workspace::rename(conn, &workspace_id, &title))
                    .map(|_| ())
                    .map_err(map_db_error)
            })
            .await
            .map_err(|error| internal(format!("workspace rename task: {error}")))??;
            Ok(WorkspaceResponse::Ack)
        }
        WorkspaceRequest::Delete { workspace_id } => {
            context.identity.require_owner("Workspace::Delete")?;
            let workspace_id = workspace_id.as_str().to_string();
            let service = backend.service.clone();
            tokio::task::spawn_blocking(move || {
                service
                    .owners()
                    .db()
                    .write_blocking(move |conn| workspace::delete(conn, &workspace_id))
                    .map(|_| ())
                    .map_err(map_db_error)
            })
            .await
            .map_err(|error| internal(format!("workspace delete task: {error}")))??;
            Ok(WorkspaceResponse::Ack)
        }
        WorkspaceRequest::MoveSession {
            session_id,
            workspace_id,
        } => {
            context.identity.require_owner("Workspace::MoveSession")?;
            backend.session_for(context, &session_id).await?;
            let session_id = session_id.as_str().to_string();
            let workspace_id = workspace_id.as_str().to_string();
            let service = backend.service.clone();
            tokio::task::spawn_blocking(move || {
                service
                    .owners()
                    .db()
                    .write_blocking(move |conn| {
                        if !sessions::session_exists(conn, &session_id)? {
                            return Err(DbError::SessionNotFound {
                                session_id: session_id.clone(),
                            });
                        }
                        workspace::move_session(conn, &session_id, &workspace_id)
                    })
                    .map(|_| ())
                    .map_err(map_db_error)
            })
            .await
            .map_err(|error| internal(format!("workspace move-session task: {error}")))??;
            Ok(WorkspaceResponse::Ack)
        }
        WorkspaceRequest::Clone {
            url,
            target_dir,
            branch,
            depth,
            grant,
        } => {
            #[cfg(feature = "desktop")]
            {
                return super::workspace_clone::handle_clone(
                    backend, context, url, target_dir, branch, depth, grant,
                )
                .await;
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = (url, target_dir, branch, depth, grant);
                context.identity.require_owner("Workspace::Clone")?;
                Err(RpcError {
                    code: qaqh_protocol::ErrorCode::Unavailable,
                    message: "workspace clone is disabled on this platform".into(),
                    retryable: false,
                })
            }
        }
        WorkspaceRequest::CancelClone { clone_id } => {
            #[cfg(feature = "desktop")]
            {
                return super::workspace_clone::handle_cancel_clone(backend, context, &clone_id);
            }
            #[cfg(not(feature = "desktop"))]
            {
                let _ = clone_id;
                context.identity.require_owner("Workspace::CancelClone")?;
                Err(RpcError {
                    code: qaqh_protocol::ErrorCode::Unavailable,
                    message: "workspace clone is disabled on this platform".into(),
                    retryable: false,
                })
            }
        }
        WorkspaceRequest::ListClones => {
            #[cfg(feature = "desktop")]
            {
                return super::workspace_clone::handle_list_clones(backend, context);
            }
            #[cfg(not(feature = "desktop"))]
            {
                context.identity.require_owner("Workspace::ListClones")?;
                Ok(WorkspaceResponse::Clones(Vec::new()))
            }
        }
    }?;
    if mutating {
        backend.publish_daemon_event(DaemonEvent::WorkspacesChanged);
    }
    Ok(response)
}

pub(super) fn source_session_workspace(
    service: &QaqhService,
    session_id: &str,
) -> Result<PathBuf, String> {
    let owned = session_id.to_string();
    let cwd = service
        .owners()
        .db()
        .read_blocking(move |conn| sessions::session_row(conn, &owned))
        .map_err(|error| error.to_string())?
        .and_then(|row| row.cwd)
        .filter(|cwd| !cwd.is_empty() && cwd != ".");

    let Some(cwd) = cwd else {
        let path = qaqh_config_schema::platform::default_session_workspace_dir(session_id);
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("create session workspace {}: {error}", path.display()))?;
        return Ok(path);
    };

    let path = PathBuf::from(cwd);
    if !path.is_dir() {
        if !qaqh_config_schema::platform::is_managed_session_workspace(&path) {
            return Err(format!(
                "session workspace does not exist: {}",
                path.display()
            ));
        }
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("create session workspace {}: {error}", path.display()))?;
    }
    Ok(path)
}

pub(super) fn effective_session_workspace(
    service: &QaqhService,
    session_id: &str,
) -> Result<PathBuf, String> {
    let path = source_session_workspace(service, session_id)?;

    #[cfg(feature = "desktop")]
    {
        match qaqh_gitx::WorktreeManager::new(&path).record_for_session(session_id) {
            Ok(Some(record)) if record.path.is_dir() => Ok(record.path),
            Ok(Some(record)) => Err(format!(
                "session {session_id} is bound to missing worktree {}",
                record.path.display()
            )),
            Ok(None) => Ok(path),
            Err(error) => Err(format!(
                "session {session_id} worktree lookup failed: {error}"
            )),
        }
    }
    #[cfg(not(feature = "desktop"))]
    {
        let _ = session_id;
        Ok(path)
    }
}

pub(super) fn path_is_within(path: &Path, root: &Path) -> bool {
    let path = qaqh_config_schema::platform::strip_verbatim(path);
    let root = qaqh_config_schema::platform::strip_verbatim(root);
    path.starts_with(root)
}

pub(super) fn map_entry(entry: qaqh_session::db::workspace::WorkspaceEntry) -> Result<WorkspaceEntry, RpcError> {
    let id = WorkspaceId::new(entry.id)
        .map_err(|error| bad_request(format!("invalid persisted workspace id: {error}")))?;
    let session_ids = entry
        .session_ids
        .into_iter()
        .map(|id| {
            SessionId::new(id)
                .map_err(|error| bad_request(format!("invalid persisted session id: {error}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(WorkspaceEntry {
        id,
        path: entry.path,
        title: entry.title,
        order: entry.order,
        session_ids,
        missing_dir: entry.missing_dir,
    })
}

pub(super) fn map_db_error(error: DbError) -> RpcError {
    match error {
        DbError::Workspace(message) => bad_request(message),
        DbError::SessionNotFound { session_id } => {
            bad_request(format!("session `{session_id}` does not exist"))
        }
        other => super::internal(format!("workspace database operation failed: {other}")),
    }
}
