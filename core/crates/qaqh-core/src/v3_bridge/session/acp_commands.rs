
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, LoadSessionRequest, NewSessionRequest, PromptRequest,
    TextContent,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::Agent;
use qaqh_protocol::{
    CommandInteractionResolution, CommandRequest, CommandResponse, InputId, PermissionGrantScope,
    RpcError, SessionId,
};
use qaqh_session::db::sessions;

use super::super::{RealBackend, internal};
use crate::v3_server::facade::CallContext;

pub(super) async fn route(
    backend: &RealBackend,
    context: &CallContext,
    request: CommandRequest,
    session_id: &SessionId,
    agent_id: &str,
) -> Result<CommandResponse, RpcError> {
    match request {
        CommandRequest::SendPrompt {
            input_id, text, ..
        } => send_prompt(backend, context, session_id, agent_id, &input_id, &text).await,
        CommandRequest::CancelTurn { .. } => cancel_turn(backend, agent_id, session_id).await,
        CommandRequest::RespondInteraction { resolution, .. } => {
            let (approve, approve_always) = match resolution {
                CommandInteractionResolution::Approve { scope } => (
                    true,
                    matches!(scope, PermissionGrantScope::Session | PermissionGrantScope::Persistent),
                ),
                CommandInteractionResolution::Reject { .. }
                | CommandInteractionResolution::Dismiss => (false, false),
                CommandInteractionResolution::Answer { .. } => {
                    return Err(internal("ACP 权限交互不支持 Answer 决议"));
                }
            };
            respond_interaction(backend, session_id, approve, approve_always)
        }
        CommandRequest::InvokeSurfaceAction { invocation, .. } => {
            let text = format!(
                "[a2ui action] surface={} component={} action={} context={:?}",
                invocation.surface_id,
                invocation.component_id,
                invocation.action_name,
                invocation.resolved_context
            );
            backend
                .acp_clients
                .ensure_connection(agent_id)
                .await
                .map_err(internal)?;
            let connection = backend
                .acp_clients
                .connection(agent_id)
                .ok_or_else(|| internal(format!("ACP Agent `{agent_id}` 连接不可用")))?;
            let acp_session_id = ensure_acp_session(backend, &connection, session_id, agent_id).await?;
            let request = PromptRequest::new(
                acp_session_id,
                vec![ContentBlock::Text(TextContent::new(text))],
            );
            let manager = backend.acp_clients.clone();
            let sid = session_id.clone();
            tokio::spawn(async move {
                if let Err(error) = connection.send_request(request).block_task().await {
                    log::error!("[acp] surface action failed for {sid}: {error}");
                    manager.cancel_all_permissions();
                }
            });
            Ok(CommandResponse::InteractionAccepted)
        }
        other => Err(internal(format!("ACP 会话不支持命令 {other:?}"))),
    }
}

pub(super) async fn send_prompt(
    backend: &RealBackend,
    _context: &CallContext,
    session_id: &SessionId,
    agent_id: &str,
    input_id: &InputId,
    text: &str,
) -> Result<CommandResponse, RpcError> {
    backend
        .acp_clients
        .ensure_connection(agent_id)
        .await
        .map_err(internal)?;
    let connection = backend
        .acp_clients
        .connection(agent_id)
        .ok_or_else(|| internal(format!("ACP Agent `{agent_id}` 连接不可用")))?;

    let acp_session_id = ensure_acp_session(backend, &connection, session_id, agent_id).await?;
    let request = PromptRequest::new(
        acp_session_id.clone(),
        vec![ContentBlock::Text(TextContent::new(text.to_string()))],
    );
    let manager = backend.acp_clients.clone();
    let sid = session_id.clone();
    tokio::spawn(async move {
        match connection
            .send_request(request)
            .block_task()
            .await
        {
            Ok(_response) => {
                let _ = manager;
                let _ = sid;
            }
            Err(error) => {
                log::error!("[acp] prompt failed for {sid}: {error}");
                manager.cancel_all_permissions();
            }
        }
    });
    Ok(CommandResponse::Accepted {
        input_id: input_id.clone(),
    })
}

async fn ensure_acp_session(
    backend: &RealBackend,
    connection: &ConnectionTo<Agent>,
    session_id: &SessionId,
    agent_id: &str,
) -> Result<agent_client_protocol::v1::schema::SessionId, RpcError> {
    if let Some(existing) = backend.acp_clients.acp_session_id(session_id.as_str()) {
        let cwd = std::env::current_dir().map_err(|error| internal(error.to_string()))?;
        connection
            .send_request(LoadSessionRequest::new(
                agent_client_protocol::v1::schema::SessionId::new(existing.clone()),
                cwd,
            ))
            .block_task()
            .await
            .map_err(|error| internal(format!("ACP session/load 失败：{error}")))?;
        return Ok(agent_client_protocol::v1::schema::SessionId::new(existing));
    }
    let cwd = std::env::current_dir().map_err(|error| internal(error.to_string()))?;
    let created = connection
        .send_request(NewSessionRequest::new(cwd))
        .block_task()
        .await
        .map_err(|error| internal(format!("ACP session/new 失败：{error}")))?;
    let acp_session_id = created.session_id.to_string();
    let sid = session_id.as_str().to_string();
    let db = backend.service.owners().db();
    let db_write_id = acp_session_id.clone();
    db.write(move |conn| sessions::set_acp_session_id(conn, &sid, &db_write_id))
        .await
        .map_err(|error| internal(format!("ACP sessionId 落盘失败：{error}")))?;
    backend
        .acp_clients
        .bind_session(session_id.as_str(), acp_session_id);
    let _ = agent_id;
    Ok(created.session_id)
}

pub(super) async fn cancel_turn(
    backend: &RealBackend,
    agent_id: &str,
    session_id: &SessionId,
) -> Result<CommandResponse, RpcError> {
    let Some(acp_session_id) = backend.acp_clients.acp_session_id(session_id.as_str()) else {
        return Ok(CommandResponse::CancelAccepted);
    };
    backend
        .acp_clients
        .ensure_connection(agent_id)
        .await
        .map_err(internal)?;
    let connection = backend
        .acp_clients
        .connection(agent_id)
        .ok_or_else(|| internal("ACP 连接不可用"))?;
    connection
        .send_notification(CancelNotification::new(
            agent_client_protocol::v1::schema::SessionId::new(acp_session_id),
        ))
        .map_err(|error| internal(format!("ACP session/cancel 失败：{error}")))?;
    backend.acp_clients.cancel_all_permissions();
    Ok(CommandResponse::CancelAccepted)
}

pub(super) fn respond_interaction(
    backend: &RealBackend,
    session_id: &SessionId,
    approve: bool,
    approve_always: bool,
) -> Result<CommandResponse, RpcError> {
    let Some(acp_session_id) = backend.acp_clients.acp_session_id(session_id.as_str()) else {
        return Err(internal("该会话没有挂起的 ACP 权限请求"));
    };
    let resolved = backend
        .acp_clients
        .resolve_permission(&acp_session_id, approve_always, !approve);
    if !resolved {
        return Err(internal("ACP 权限请求已结算或不存在"));
    }
    Ok(CommandResponse::InteractionAccepted)
}
