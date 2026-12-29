use std::sync::Arc;

use qaqh_protocol::{
    ExecSessionId, InteractionId, MemberBackend, ModelSelection, SessionId, ToolMode,
};
use qaqh_protocol::{
    CommandInteractionResolution, CommandResponse, RpcError, SessionResponse, SessionSettingsPatch,
    SessionSummary,
};
use qaqh_engine::actors::InternalSessionCommand;
use qaqh_engine::QaqhService;

use super::super::{RealBackend, bad_request, internal};
use qaqh_protocol::{DaemonEvent, SessionEvent};
use super::mappings::{model_selection_stored, runtime_mode, summary_entry};
use super::roster::{self, HandoffSeed};
use crate::v3_server::facade::CallContext;
use crate::v3_server::session_runtime::SessionRuntime;

pub(super) struct CreateSession {
    pub(super) title: Option<String>,
    pub(super) cwd: Option<String>,
    pub(super) tool_mode: Option<ToolMode>,
    pub(super) model_selection: Option<ModelSelection>,
    pub(super) custom_tools: Option<Vec<String>>,
    pub(super) handoff_from: Option<SessionId>,
    pub(super) backend: Option<MemberBackend>,
}

pub(super) async fn create(
    backend: &RealBackend,
    context: &CallContext,
    request: CreateSession,
) -> Result<SessionResponse, RpcError> {
    let CreateSession {
        title,
        cwd,
        tool_mode,
        model_selection,
        custom_tools,
        handoff_from,
        backend: requested_backend,
    } = request;
    if cwd.is_some() {
        context.identity.require_owner("session.create.cwd")?;
    }
    if let Some(session_id) = &handoff_from {
        backend.session_for(context, session_id).await?;
    }
    if tool_mode != Some(ToolMode::Custom) && custom_tools.is_some() {
        return Err(bad_request("custom_tools 仅在 Custom 工具模式下有效"));
    }

    let id = backend
        .service
        .create_session_command_with_backend(
            cwd,
            title,
            model_selection.map(model_selection_stored),
            tool_mode.map(runtime_mode),
            custom_tools,
            handoff_from.map(|id| id.as_str().to_string()),
            requested_backend,
        )
        .await
        .map_err(|error| internal(error.to_string()))?;
    let runtime = backend.state.register_session(
        id.clone(),
        &format!("os:{}", backend.state.identity.os_user()),
    );
    runtime.allow_device(&context.identity.device);
    let summary = summary(backend, &id).await?;
    backend.publish_daemon_event(DaemonEvent::SessionUpserted {
        session: Box::new(summary.clone()),
    });
    Ok(SessionResponse::Created(summary))
}

pub(super) async fn acp_backend_for(
    backend: &RealBackend,
    session_id: &SessionId,
) -> Result<Option<String>, RpcError> {
    let raw = session_id.as_str().to_string();
    let row = backend
        .service
        .owners()
        .db()
        .read(move |conn| qaqh_session::db::sessions::session_row(conn, &raw))
        .await
        .map_err(|error| internal(format!("lookup session backend: {error}")))?;
    Ok(row.and_then(|row| {
        if row.backend_kind == "acp" {
            row.acp_agent_id
        } else {
            None
        }
    }))
}

pub(super) struct SessionRowExtra {
    pub(super) custom_tools: Vec<String>,
    pub(super) created_at_ms: u64,
    pub(super) updated_at_ms: u64,
}

fn read_session_extras(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<std::collections::HashMap<String, SessionRowExtra>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, custom_tools_json, created_at_ms, updated_at_ms FROM sessions",
    )?;
    let rows = stmt.query_map([], |row| {
        let id: String = row.get(0)?;
        let custom_tools = row
            .get::<_, Option<String>>(1)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let created_at_ms = row.get::<_, i64>(2)?.max(0) as u64;
        let updated_at_ms = row.get::<_, i64>(3)?.max(0) as u64;
        Ok((
            id,
            SessionRowExtra {
                custom_tools,
                created_at_ms,
                updated_at_ms,
            },
        ))
    })?;
    rows.collect()
}

pub(super) async fn list(
    backend: &RealBackend,
    context: &CallContext,
    include_archived: bool,
) -> Result<SessionResponse, RpcError> {
    let service = backend.service.clone();

    let (sessions, mut extras, roster) = tokio::task::spawn_blocking(move || {
        let sessions = service
            .list_sessions(include_archived)
            .map_err(|error| error.to_string())?;
        let extras = service
            .owners()
            .db()
            .read_blocking(read_session_extras)
            .map_err(|error| error.to_string())?;
        let roster = roster_index(&service, &sessions)?;
        Ok::<_, String>((sessions, extras, roster))
    })
    .await
    .map_err(|error| internal(format!("session list task: {error}")))?
    .map_err(internal)?;
    let mut visible = Vec::new();
    for entry in sessions {
        let id = SessionId::new(entry.meta.session_id.clone())
            .map_err(|error| internal(format!("invalid persisted session id: {error}")))?;
        let Some(runtime) = backend.ensure_session_runtime(&id).await? else {
            continue;
        };
        if runtime.can_access(&context.identity.device) {
            let extra = extras.remove(id.as_str());
            visible.push(summary_entry(
                entry,
                extra.as_ref(),
                roster.get(id.as_str()).cloned(),
            )?);
        }
    }
    Ok(SessionResponse::Sessions(visible))
}

/// 同步构造权威会话摘要（供全局事件观察者在事件回调内使用）。
pub(crate) fn summary_sync(
    service: &QaqhService,
    id: &SessionId,
) -> Result<SessionSummary, RpcError> {
    let sessions = service
        .list_sessions(true)
        .map_err(|error| internal(error.to_string()))?;
    let roster = roster_index(service, &sessions).map_err(internal)?;
    let entry = sessions
        .into_iter()
        .find(|entry| entry.meta.session_id == id.as_str())
        .ok_or_else(|| crate::v3_server::error::not_found(format!("会话 `{id}` 不存在")))?;
    let raw = id.as_str().to_string();
    let row = service
        .owners()
        .db()
        .read_blocking(move |conn| qaqh_session::db::sessions::session_row(conn, &raw))
        .map_err(|error| internal(format!("session summary row: {error}")))?;
    let extra = row.map(|row| SessionRowExtra {
        custom_tools: row.custom_tools,
        created_at_ms: row.created_at_ms.max(0) as u64,
        updated_at_ms: row.updated_at_ms.max(0) as u64,
    });
    summary_entry(entry, extra.as_ref(), roster.get(id.as_str()).cloned())
}

pub(super) async fn summary(
    backend: &RealBackend,
    id: &SessionId,
) -> Result<SessionSummary, RpcError> {
    let service = backend.service.clone();
    let raw = id.as_str().to_string();

    let (sessions, row, roster) = tokio::task::spawn_blocking(move || {
        let sessions = service
            .list_sessions(true)
            .map_err(|error| error.to_string())?;
        let row = service
            .owners()
            .db()
            .read_blocking(|conn| qaqh_session::db::sessions::session_row(conn, &raw))
            .map_err(|error| error.to_string())?;
        let roster = roster_index(&service, &sessions)?;
        Ok::<_, String>((sessions, row, roster))
    })
    .await
    .map_err(|error| internal(format!("session summary task: {error}")))?
    .map_err(internal)?;
    let entry = sessions
        .into_iter()
        .find(|entry| entry.meta.session_id == id.as_str())
        .ok_or_else(|| crate::v3_server::error::not_found(format!("会话 `{id}` 不存在")))?;
    let extra = row.map(|row| SessionRowExtra {
        custom_tools: row.custom_tools,
        created_at_ms: row.created_at_ms.max(0) as u64,
        updated_at_ms: row.updated_at_ms.max(0) as u64,
    });
    summary_entry(entry, extra.as_ref(), roster.get(id.as_str()).cloned())
}

fn roster_index(
    service: &QaqhService,
    sessions: &[qaqh_session::SessionListEntry],
) -> Result<std::collections::HashMap<String, qaqh_protocol::SessionRoster>, String> {
    let members = service
        .owners()
        .db()
        .read_blocking(qaqh_session::db::team::member_list_all)
        .map_err(|error| format!("team roster: {error}"))?;
    let seeds = sessions
        .iter()
        .map(|entry| HandoffSeed {
            session_id: entry.meta.session_id.clone(),
            handoff_from: entry.meta.handoff_from_session_id.clone(),
        })
        .collect::<Vec<_>>();
    Ok(roster::index(&seeds, &members))
}

pub(super) async fn patch_settings(
    backend: &RealBackend,
    runtime: &Arc<SessionRuntime>,
    patch: SessionSettingsPatch,
    expected_revision: u64,
) -> Result<(), RpcError> {
    let next_tool_mode = patch.tools.as_ref().map(|tools| match tools {
        qaqh_protocol::ToolsSettingPatch::Core => ToolMode::Core,
        qaqh_protocol::ToolsSettingPatch::Standard => ToolMode::Standard,
        qaqh_protocol::ToolsSettingPatch::Custom { .. } => ToolMode::Custom,
        qaqh_protocol::ToolsSettingPatch::Ptc => ToolMode::Ptc,
    });
    backend
        .service
        .patch_session_settings(runtime.id.as_str(), patch, expected_revision)
        .await
        .map_err(|error| internal(error.to_string()))?;
    if let Some(mode) = next_tool_mode {
        runtime.set_tool_mode(mode);
    }
    runtime.emit(SessionEvent::CatalogChanged {
        session_id: runtime.id.clone(),
    });
    Ok(())
}

pub(super) async fn respond_interaction(
    backend: &RealBackend,
    session_id: &SessionId,
    interaction_id: &InteractionId,
    resolution: CommandInteractionResolution,
) -> Result<CommandResponse, RpcError> {
    let service = backend.service.clone();
    let raw = session_id.as_str().to_string();
    let wanted = interaction_id.as_str().to_string();

    let interaction = tokio::task::spawn_blocking(move || {
        let interactions = service
            .owners()
            .db()
            .read_blocking(|conn| qaqh_session::db::interactions::pending_interactions(conn, &raw))
            .map_err(|error| error.to_string())?;
        interactions
            .into_iter()
            .find(|row| row.interaction_id == wanted)
            .ok_or_else(|| format!("interaction not found: {wanted}"))
    })
    .await
    .map_err(|error| internal(format!("interaction lookup task: {error}")))?
    .map_err(internal)?;
    let call_id = interaction.call_id.clone();
    let command = match (interaction.kind.as_str(), resolution) {
        ("permission", CommandInteractionResolution::Approve { scope }) => {
            InternalSessionCommand::RespondPermission {
                call_id: call_id.ok_or_else(|| internal("permission interaction 缺 call_id"))?,
                approved: true,
                scope,
            }
        }
        ("permission", CommandInteractionResolution::Reject { .. }) => {
            InternalSessionCommand::RespondPermission {
                call_id: call_id.ok_or_else(|| internal("permission interaction 缺 call_id"))?,
                approved: false,

                scope: qaqh_protocol::PermissionGrantScope::Once,
            }
        }
        ("ask", CommandInteractionResolution::Answer { answers }) => {
            InternalSessionCommand::RespondAsk {
                interaction_id: interaction_id.as_str().to_string(),
                answers,
            }
        }
        ("ask" | "auth", CommandInteractionResolution::Dismiss) => {
            InternalSessionCommand::DismissAsk {
                interaction_id: interaction_id.as_str().to_string(),
            }
        }
        (kind, _) => return Err(bad_request(format!("交互种类 `{kind}` 不支持该处置"))),
    };
    dispatch(&backend.service, session_id, command).await?;
    Ok(CommandResponse::InteractionAccepted)
}

pub(super) async fn stop_exec(
    backend: &RealBackend,
    context: &CallContext,
    id: &ExecSessionId,
    reason: qaqh_protocol::ExecStopReason,
) -> Result<CommandResponse, RpcError> {
    let owner = backend
        .service
        .exec_session_owner(&qaqh_tool_core::ExecSessionId::new(id.as_str().to_string()))
        .map_err(|error| internal(error.to_string()))?
        .ok_or_else(|| crate::v3_server::error::not_found(format!("执行会话 `{id}` 不存在")))?;
    let session_id = SessionId::new(owner).map_err(|error| internal(error.to_string()))?;
    backend.session_for(context, &session_id).await?;
    backend
        .service
        .stop_exec_session(
            session_id.as_str(),
            &qaqh_tool_core::ExecSessionId::new(id.as_str()),
            reason,
        )
        .map_err(|error| internal(error.to_string()))?;
    Ok(CommandResponse::CancelAccepted)
}

pub(super) async fn dispatch(
    service: &QaqhService,
    session_id: &SessionId,
    command: InternalSessionCommand,
) -> Result<(), RpcError> {
    service
        .dispatch_session_command(session_id.as_str(), command)
        .await
        .map_err(|error| internal(error.to_string()))
}
