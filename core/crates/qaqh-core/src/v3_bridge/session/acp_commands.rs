
use std::path::PathBuf;

use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, LoadSessionRequest, NewSessionRequest, PromptRequest,
    SetSessionConfigOptionRequest, SetSessionModeRequest, SessionConfigOption,
    SessionConfigOptionValue, SessionConfigValueId, SessionModeId, TextContent,
};
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, Error as AcpError};
use qaqh_protocol::{
    AcpConfigValue, AcpSessionOptionsView, CommandInteractionResolution, CommandRequest,
    CommandResponse, InputId, PermissionGrantScope, RpcError, SessionId, TurnTerminal,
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
            invoke_surface_action(
                backend,
                session_id,
                agent_id,
                format!(
                    "[a2ui action] surface={} component={} action={} context={:?}",
                    invocation.surface_id,
                    invocation.component_id,
                    invocation.action_name,
                    invocation.resolved_context
                ),
            )
            .await
        }
        CommandRequest::SetAcpMode {
            session_id: target,
            mode_id,
        } => set_acp_mode(backend, &target, agent_id, &mode_id).await,
        CommandRequest::SetAcpConfigOption {
            session_id: target,
            config_id,
            value,
        } => set_acp_config_option(backend, &target, agent_id, &config_id, value).await,
        other => Err(internal(format!("ACP 会话不支持命令 {other:?}"))),
    }
}

async fn invoke_surface_action(
    backend: &RealBackend,
    session_id: &SessionId,
    agent_id: &str,
    text: String,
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
        acp_session_id,
        vec![ContentBlock::Text(TextContent::new(text))],
    );
    let manager = backend.acp_clients.clone();
    let sid = session_id.clone();
    tokio::spawn(async move {
        if let Err(error) = send_blocking(&connection, request).await {
            log::error!("[acp] surface action failed for {sid}: {error}");
            manager.cancel_all_permissions();
        }
    });
    Ok(CommandResponse::InteractionAccepted)
}

pub(super) async fn send_prompt(
    backend: &RealBackend,
    context: &CallContext,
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
    let turn_id = backend
        .acp_clients
        .start_turn(session_id.as_str(), input_id.as_str(), text)
        .await
        .map_err(internal)?;
    let request = PromptRequest::new(
        acp_session_id.clone(),
        vec![ContentBlock::Text(TextContent::new(text.to_string()))],
    );
    let manager = backend.acp_clients.clone();
    let sid = session_id.clone();
    let agent = agent_id.to_string();
    let _ = context;
    tokio::spawn(async move {
        match send_blocking(&connection, request).await {
            Ok(_response) => {
                manager
                    .finish_turn(
                        sid.as_str(),
                        TurnTerminal::Completed,
                        None,
                    )
                    .await;
            }
            Err(error) => {
                log::error!("[acp] prompt failed for {sid}: {error}");
                manager.drop_dead_connection(&agent);
                manager
                    .finish_turn(
                        sid.as_str(),
                        TurnTerminal::Failed {
                            code: "acp_prompt_failed".to_string(),
                            message: error.to_string(),
                        },
                        None,
                    )
                    .await;
                manager.cancel_all_permissions();
            }
        }
    });
    let _ = turn_id;
    Ok(CommandResponse::Accepted {
        input_id: input_id.clone(),
    })
}

async fn send_blocking<Req, Resp>(
    connection: &ConnectionTo<Agent>,
    request: Req,
) -> Result<Resp, AcpError>
where
    Req: agent_client_protocol::JsonRpcRequest<Response = Resp>,
    Resp: agent_client_protocol::JsonRpcResponse,
{
    connection
        .send_request(request)
        .block_task()
        .await
}

async fn ensure_acp_session(
    backend: &RealBackend,
    connection: &ConnectionTo<Agent>,
    session_id: &SessionId,
    agent_id: &str,
) -> Result<agent_client_protocol::v1::schema::SessionId, RpcError> {
    let cwd = resolve_session_cwd(backend, session_id).await?;
    if let Some(existing) = backend.acp_clients.acp_session_id(session_id.as_str()) {
        let supports_load = backend
            .acp_clients
            .agent_supports_load(agent_id)
            .unwrap_or_else(|| backend.acp_clients.supports_load_session(session_id.as_str()));
        if supports_load {
            let response = connection
                .send_request(LoadSessionRequest::new(existing.clone(), cwd))
                .block_task()
                .await
                .map_err(|error| internal(format!("ACP session/load 失败：{error}")))?;
            backend.acp_clients.bind_session(
                session_id.as_str(),
                existing.clone(),
            );
            backend.acp_clients.apply_initial_options(
                session_id.as_str(),
                response.modes.as_ref(),
                response.config_options.as_deref(),
                None,
            );
            return Ok(agent_client_protocol::v1::schema::SessionId::new(existing));
        }
    }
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
    backend.acp_clients.apply_initial_options(
        session_id.as_str(),
        created.modes.as_ref(),
        created.config_options.as_deref(),
        None,
    );
    let _ = agent_id;
    Ok(created.session_id)
}

async fn resolve_session_cwd(
    backend: &RealBackend,
    session_id: &SessionId,
) -> Result<PathBuf, RpcError> {
    let raw = session_id.as_str().to_string();
    let row = backend
        .service
        .owners()
        .db()
        .read(move |conn| sessions::session_row(conn, &raw))
        .await
        .map_err(|error| internal(format!("读取会话工作区失败：{error}")))?;
    if let Some(cwd) = row.and_then(|row| row.cwd).filter(|cwd| !cwd.trim().is_empty()) {
        return Ok(PathBuf::from(cwd));
    }
    std::env::current_dir().map_err(|error| internal(error.to_string()))
}

async fn set_acp_mode(
    backend: &RealBackend,
    session_id: &SessionId,
    agent_id: &str,
    mode_id: &str,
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
    connection
        .send_request(SetSessionModeRequest::new(
            acp_session_id,
            SessionModeId::new(mode_id.to_string()),
        ))
        .block_task()
        .await
        .map_err(|error| internal(format!("ACP session/set_mode 失败：{error}")))?;
    backend
        .acp_clients
        .update_current_mode(session_id.as_str(), mode_id.to_string());
    let options = backend
        .acp_clients
        .session_options(session_id.as_str())
        .unwrap_or_else(AcpSessionOptionsView::default);
    Ok(CommandResponse::AcpOptionsUpdated(options))
}

async fn set_acp_config_option(
    backend: &RealBackend,
    session_id: &SessionId,
    agent_id: &str,
    config_id: &str,
    value: AcpConfigValue,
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
    let value = match value {
        AcpConfigValue::Select(value) => {
            SessionConfigOptionValue::ValueId {
                value: SessionConfigValueId::new(value),
            }
        }
        AcpConfigValue::Boolean(value) => SessionConfigOptionValue::Boolean { value },
    };
    let response = connection
        .send_request(SetSessionConfigOptionRequest::new(
            acp_session_id,
            agent_client_protocol::v1::schema::SessionConfigId::new(config_id.to_string()),
            value,
        ))
        .block_task()
        .await
        .map_err(|error| internal(format!("ACP session/set_config_option 失败：{error}")))?;
    let config_options: Vec<SessionConfigOption> = response.config_options;
    backend
        .acp_clients
        .update_config_options(session_id.as_str(), &config_options);
    let options = backend
        .acp_clients
        .session_options(session_id.as_str())
        .unwrap_or_else(AcpSessionOptionsView::default);
    Ok(CommandResponse::AcpOptionsUpdated(options))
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
    backend
        .acp_clients
        .finish_turn(
            session_id.as_str(),
            TurnTerminal::Cancelled {
                code: "user".to_string(),
            },
            None,
        )
        .await;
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
