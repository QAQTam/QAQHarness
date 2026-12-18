
#[cfg(feature = "desktop")]
mod acp_commands;
mod commands;
mod mappings;
mod team;
mod views;

use qaqh_engine::session_input::{InputImage, SessionTurnInput};
use qaqh_protocol::ContentRef;
use qaqh_protocol::{
    self as v3, CommandRequest, CommandResponse, DaemonEvent, ErrorCode, RpcError, SessionRequest,
    SessionResponse, ToolCatalogRequest, ToolCatalogResponse,
};
use qaqh_engine::actors::InternalSessionCommand;

use super::{RealBackend, bad_request, internal};
use crate::v3_server::facade::CallContext;
use crate::v3_server::identity::Scope;

use commands::{
    CreateSession, create, dispatch, list, patch_settings, respond_interaction, stop_exec, summary,
};
pub(crate) use commands::summary_sync;
use mappings::runtime_mode;
use team::team;
use views::{page, snapshot};

pub(crate) use mappings::model_selection_stored;

pub(crate) async fn handle_session(
    backend: &RealBackend,
    context: &CallContext,
    request: SessionRequest,
) -> Result<SessionResponse, RpcError> {
    match request {
        SessionRequest::Create {
            title,
            cwd,
            tool_mode,
            model_selection,
            custom_tools,
            handoff_from,
            backend: requested_backend,
        } => {
            create(
                backend,
                context,
                CreateSession {
                    title,
                    cwd,
                    tool_mode,
                    model_selection,
                    custom_tools,
                    handoff_from,
                    backend: requested_backend,
                },
            )
            .await
        }
        SessionRequest::List { include_archived } => list(backend, context, include_archived).await,
        SessionRequest::GetSessionSnapshot {
            session_id,
            tail_blocks,
            tail_turns,
        } => {
            let runtime = backend.session_for(context, &session_id).await?;
            snapshot(backend, &runtime, tail_blocks, tail_turns)
                .await
                .map(|value| SessionResponse::Snapshot(Box::new(value)))
        }
        SessionRequest::TranscriptPage {
            session_id,
            before_ord,
            limit,
            timeline_epoch,
        } => {
            let runtime = backend.session_for(context, &session_id).await?;
            page(backend, &runtime, before_ord, limit, timeline_epoch)
                .await
                .map(|value| SessionResponse::Page(Box::new(value)))
        }
        SessionRequest::Rename { session_id, title } => {
            let runtime = backend.session_for(context, &session_id).await?;
            backend
                .service
                .rename_session(session_id.as_str(), &title)
                .await
                .map_err(internal)?;
            runtime.rename(title);
            upsert_summary(backend, &session_id).await
        }
        SessionRequest::Archive { session_id } => {
            backend.session_for(context, &session_id).await?;
            backend
                .service
                .archive_session(session_id.as_str(), None)
                .await
                .map_err(internal)?;
            upsert_summary(backend, &session_id).await
        }
        SessionRequest::Unarchive { session_id } => {
            backend.session_for(context, &session_id).await?;
            backend
                .service
                .unarchive_session(session_id.as_str())
                .await
                .map_err(internal)?;
            upsert_summary(backend, &session_id).await
        }
        SessionRequest::Delete { session_id } => {
            backend.session_for(context, &session_id).await?;
            backend
                .service
                .delete_session(session_id.as_str())
                .await
                .map_err(internal)?;
            backend.state.remove_session(&session_id);
            backend.publish_daemon_event(DaemonEvent::SessionRemoved {
                session_id: session_id.clone(),
            });
            Ok(SessionResponse::Ack)
        }
        SessionRequest::PatchSettings {
            session_id,
            patch,
            expected_revision,
        } => {
            let runtime = backend.session_for(context, &session_id).await?;
            patch_settings(backend, &runtime, patch, expected_revision).await?;
            upsert_summary(backend, &session_id).await
        }
        SessionRequest::Truncate {
            session_id,
            turn_id,
        } => {
            backend.session_for(context, &session_id).await?;
            dispatch(
                &backend.service,
                &session_id,
                InternalSessionCommand::Truncate {
                    turn_id: turn_id.as_str().to_string(),
                },
            )
            .await?;
            Ok(SessionResponse::Ack)
        }
        SessionRequest::SetGoal {
            session_id,
            objective,
            status,
            token_budget,
        } => {
            backend.session_for(context, &session_id).await?;

            let (service, id) = (backend.service.clone(), session_id.as_str().to_string());
            tokio::task::spawn_blocking(move || {
                service
                    .set_goal(&id, Some(&objective), status, Some(token_budget))
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("goal set task: {error}")))?
            .map_err(internal)?;
            Ok(SessionResponse::Ack)
        }
        SessionRequest::ClearGoal { session_id } => {
            backend.session_for(context, &session_id).await?;

            let (service, id) = (backend.service.clone(), session_id.as_str().to_string());
            tokio::task::spawn_blocking(move || {
                service
                    .clear_goal(&id)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("goal clear task: {error}")))?
            .map_err(internal)?;
            Ok(SessionResponse::Ack)
        }
        SessionRequest::GetTodos { session_id } => {
            backend.session_for(context, &session_id).await?;

            let service = backend.service.clone();
            let id = session_id.as_str().to_string();
            let todos = tokio::task::spawn_blocking(move || {
                service.list_todos(&id).map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| internal(format!("todo list task: {error}")))?
            .map_err(internal)?;
            Ok(SessionResponse::Todos(todos))
        }
        SessionRequest::GetTeam { session_id } => {
            backend.session_for(context, &session_id).await?;
            team(backend, session_id)
                .await
                .map(|value| SessionResponse::Team(Box::new(value)))
        }
        SessionRequest::GetSkillsCatalog { cwd } => skills_catalog(backend, context, cwd).await,
        SessionRequest::SetToolMode { session_id, mode } => {
            let runtime = backend.session_for(context, &session_id).await?;
            let name = runtime_mode(mode);
            backend
                .service
                .set_tool_mode(session_id.as_str(), &name)
                .await
                .map_err(internal)?;
            runtime.set_tool_mode(mode);
            backend
                .service
                .owners()
                .get_or_create(session_id.as_str())
                .publish(v3::SessionEvent::CatalogChanged {
                    session_id: session_id.clone(),
                });
            upsert_summary(backend, &session_id).await
        }
        SessionRequest::Attach {
            session_id,
            since_seq,
        } => {
            let runtime = backend.session_for(context, &session_id).await?;
            let owner = backend.service.owners().get_or_create(session_id.as_str());
            if since_seq > owner.current_seq() {
                return Err(rpc(ErrorCode::StaleCursor, "since_seq 超过服务端当前水位"));
            }
            runtime.attach(&context.identity);
            context
                .attached_sessions
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(session_id);
            Ok(SessionResponse::Ack)
        }
    }
}

/// 写口直返权威摘要并广播 `DaemonEvent::SessionUpserted`（前端零额外 GET、零轮询）。
async fn upsert_summary(
    backend: &RealBackend,
    session_id: &qaqh_protocol::SessionId,
) -> Result<SessionResponse, RpcError> {
    let summary = summary(backend, session_id).await?;
    backend.publish_daemon_event(DaemonEvent::SessionUpserted {
        session: Box::new(summary.clone()),
    });
    Ok(SessionResponse::Summary(summary))
}

fn surface_action_prompt(invocation: &qaqh_protocol::a2ui::A2uiActionInvocation) -> String {
    format!(
        "[a2ui action] surface={} component={} action={} context={:?}",
        invocation.surface_id, invocation.component_id, invocation.action_name, invocation.resolved_context
    )
}

pub(crate) async fn handle_command(
    backend: &RealBackend,
    context: &CallContext,
    request: CommandRequest,
) -> Result<CommandResponse, RpcError> {
    #[cfg(feature = "desktop")]
    if let Some(session_id) = match &request {
        CommandRequest::SendPrompt { session_id, .. }
        | CommandRequest::CancelTurn { session_id }
        | CommandRequest::RespondInteraction { session_id, .. }
        | CommandRequest::InvokeSurfaceAction { session_id, .. }
        | CommandRequest::SetAcpMode { session_id, .. }
        | CommandRequest::SetAcpConfigOption { session_id, .. } => Some(session_id.clone()),
        _ => None,
    } {
        if let Some(agent_id) = commands::acp_backend_for(backend, &session_id).await? {
            backend.session_for(context, &session_id).await?;
            return acp_commands::route(backend, context, request, &session_id, &agent_id).await;
        }
    }
    match request {
        CommandRequest::SendPrompt {
            session_id,
            input_id,
            text,
            attachments,
            images,
        } => {
            backend.session_for(context, &session_id).await?;
            if text.trim().is_empty() && attachments.is_empty() && images.is_empty() {
                return Err(bad_request("用户输入不能为空"));
            }
            let mut stored = Vec::with_capacity(attachments.len());
            for attachment in attachments {
                let ContentRef::Blob { hash, .. } = attachment else {
                    return Err(bad_request("附件必须是已上传的 Blob 引用"));
                };

                stored.push(ContentRef::Blob { hash, len: 0 });
            }
            let mut image_blocks = Vec::with_capacity(images.len());
            for image in images {
                let entry = backend
                    .hub
                    .get_content_async(session_id.as_str(), &image.hash.to_hex())
                    .await
                    .map_err(|error| internal(format!("读取上传图片失败：{error}")))?
                    .ok_or_else(|| bad_request("图片必须是已上传的 Blob 引用"))?;
                if entry.bytes.len() as u64 != image.len {
                    return Err(bad_request("图片字节长度与 Blob 不匹配"));
                }
                let detected = detect_image_mime(&entry.bytes)
                    .ok_or_else(|| bad_request("仅支持 PNG、JPEG、GIF、WebP 图片"))?;
                if detected != image.mime_type {
                    return Err(bad_request("图片 MIME 类型与载荷头不匹配"));
                }
                use base64::Engine as _;
                image_blocks.push(InputImage {
                    mime_type: detected.to_string(),
                    data: base64::engine::general_purpose::STANDARD.encode(&entry.bytes),
                });
            }
            dispatch(
                &backend.service,
                &session_id,
                InternalSessionCommand::SendInput(SessionTurnInput {
                    text,
                    images: image_blocks,
                    attachments: stored,
                    message_id: Some(input_id.as_str().to_string()),
                    input_purpose: qaqh_protocol::InputPurpose::TriggerTurn,
                    ..SessionTurnInput::default()
                }),
            )
            .await?;
            Ok(CommandResponse::Accepted { input_id })
        }
        CommandRequest::CancelTurn { session_id } => {
            backend.session_for(context, &session_id).await?;
            dispatch(
                &backend.service,
                &session_id,
                InternalSessionCommand::CancelTurn { turn_id: None },
            )
            .await?;
            Ok(CommandResponse::CancelAccepted)
        }
        CommandRequest::RespondInteraction {
            session_id,
            interaction_id,
            resolution,
        } => {
            backend.session_for(context, &session_id).await?;
            respond_interaction(backend, &session_id, &interaction_id, resolution).await
        }
        CommandRequest::InvokeSurfaceAction { session_id, invocation } => {
            backend.session_for(context, &session_id).await?;
            match invocation.target {
                qaqh_protocol::a2ui::A2uiActionTarget::LocalRenderer => {
                    Ok(CommandResponse::InteractionAccepted)
                }
                qaqh_protocol::a2ui::A2uiActionTarget::AgentSession => {
                    let text = surface_action_prompt(&invocation);
                    dispatch(
                        &backend.service,
                        &session_id,
                        InternalSessionCommand::SendInput(SessionTurnInput {
                            text,
                            images: Vec::new(),
                            attachments: Vec::new(),
                            message_id: None,
                            input_purpose: qaqh_protocol::InputPurpose::TriggerTurn,
                            ..SessionTurnInput::default()
                        }),
                    )
                    .await?;
                    Ok(CommandResponse::InteractionAccepted)
                }
            }
        }
        CommandRequest::StopTeam { team_id } => {
            backend
                .service
                .stop_team(&team_id)
                .await
                .map_err(|error| internal(format!("StopTeam failed: {error}")))?;
            Ok(CommandResponse::CancelAccepted)
        }
        CommandRequest::DeleteTeam { team_id } => {
            let _ = backend
                .service
                .delete_team(&team_id)
                .await
                .map_err(|error| internal(format!("DeleteTeam failed: {error}")))?;
            Ok(CommandResponse::CancelAccepted)
        }
        CommandRequest::ExecInterrupt { exec_session_id } => {
            stop_exec(
                backend,
                context,
                &exec_session_id,
                qaqh_protocol::ExecStopReason::UserStop,
            )
            .await
        }
        CommandRequest::ExecTerminate { exec_session_id } => {
            stop_exec(
                backend,
                context,
                &exec_session_id,
                qaqh_protocol::ExecStopReason::UserStop,
            )
            .await
        }
        CommandRequest::SetAcpMode { .. } | CommandRequest::SetAcpConfigOption { .. } => {
            Err(bad_request("ACP 选项控制仅支持外部 ACP 后端会话"))
        }
    }
}

pub(crate) async fn handle_catalog(
    backend: &RealBackend,
    context: &CallContext,
    request: ToolCatalogRequest,
) -> Result<ToolCatalogResponse, RpcError> {
    let ToolCatalogRequest::Get { session_id } = request;
    backend.session_for(context, &session_id).await?;
    let catalog = backend
        .service
        .session_tool_catalog(session_id.as_str())
        .await
        .map_err(|error| internal(error.to_string()))?;
    Ok(ToolCatalogResponse::Catalog(Box::new(catalog)))
}

async fn skills_catalog(
    backend: &RealBackend,
    context: &CallContext,
    cwd: Option<String>,
) -> Result<SessionResponse, RpcError> {
    if context.identity.scope != Scope::Owner {
        let Some(cwd) = cwd.as_deref() else {
            return Err(crate::v3_server::error::denied(
                "paired devices must request a skills cwd",
            ));
        };
        let requested = std::path::PathBuf::from(cwd.to_string());
        let requested = tokio::task::spawn_blocking(move || std::fs::canonicalize(requested))
            .await
            .map_err(|error| internal(format!("skills cwd task: {error}")))?
            .map_err(|error| bad_request(format!("skills cwd is not accessible: {error}")))?;
        let mut allowed = false;
        for session in backend.state.sessions() {
            if !session.can_access(&context.identity.device) {
                continue;
            }

            let service = backend.service.clone();
            let id = session.id.as_str().to_string();
            let root = tokio::task::spawn_blocking(move || {
                super::workspace::effective_session_workspace(&service, &id).map_err(internal)
            })
            .await
            .map_err(|error| internal(format!("session workspace task: {error}")))??;
            let root = tokio::task::spawn_blocking(move || std::fs::canonicalize(root))
                .await
                .map_err(|error| internal(format!("workspace canonicalize task: {error}")))?
                .map_err(|error| {
                    internal(format!("canonicalize session workspace: {error}"))
                })?;
            if super::workspace::path_is_within(&requested, &root) {
                allowed = true;
                break;
            }
        }
        if !allowed {
            return Err(crate::v3_server::error::denied(
                "skills cwd is outside the device's accessible session workspaces",
            ));
        }
    }

    let service = backend.service.clone();
    let catalog = tokio::task::spawn_blocking(move || {
        service
            .skills_catalog(cwd.as_deref())
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| internal(format!("skills catalog task: {error}")))?
    .map_err(internal)?;
    Ok(SessionResponse::Skills(catalog))
}

fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

fn rpc(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
        retryable: false,
    }
}
