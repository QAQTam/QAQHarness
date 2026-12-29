use super::*;
use super::permission::*;
use super::render::*;
use std::sync::Arc;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, Content, ContentBlock, ContentChunk, Implementation,
    InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse, PromptCapabilities, PromptRequest, PromptResponse, SessionId, SessionNotification,
    SessionUpdate, StopReason, TextContent, ToolCallContent,
    ToolCallId as AcpToolCallId, ToolCallUpdate,
    ToolCallUpdateFields,
};
use agent_client_protocol::{Agent, Error, Result, Stdio};
use qaqh_client::discovery::data_dir;
use qaqh_client::v3::{ClientError, V3Client};
use qaqh_protocol::{
    InputId, SessionId as CoreSessionId, TurnId, TurnTerminal,
};
use qaqh_config_schema::profile::ProfilesDocument;
use qaqh_protocol::{
    CommandRequest, CommandResponse, ConfigRequest, ConfigResponse,
    ControlRequest, ControlResponse, ImageRefView, InteractionKind, SessionEvent, SessionRequest, SessionResponse,
};
use tokio::sync::watch;
impl AcpAgent {
    pub(super) async fn invalidate_client(&self, stale: &Arc<Client>) {
        let mut slot = self.client.lock().await;
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, stale))
        {
            *slot = None;
        }
    }

    pub(super) async fn evict_on_broken(&self, client: &Arc<Client>, error: &ClientError) {
        if is_connection_broken(error) {
            self.invalidate_client(client).await;
        }
    }

    pub(super) async fn call_v3(
        &self,
        client: &Arc<Client>,
        request: ControlRequest,
    ) -> Result<ControlResponse> {
        match client.call(request).await {
            Ok(response) => Ok(response),
            Err(error) => {
                self.evict_on_broken(client, &error).await;
                Err(backend_error(error))
            }
        }
    }

    pub(super) async fn client(&self) -> Result<Arc<Client>> {
        let mut slot = self.client.lock().await;
        if let Some(existing) = slot.as_ref() {
            return Ok(existing.clone());
        }
        let client = V3Client::connect_local(
            &data_dir(),
            None,
            &daemon_channel(),
            &client_instance_id(),
            true,
        )
        .await
        .map_err(backend_error)?;
        let shared = Arc::new(client);
        *slot = Some(shared.clone());
        Ok(shared)
    }

    pub(super) async fn create_session(&self, request: NewSessionRequest) -> Result<NewSessionResponse> {
        let cwd = request
            .cwd
            .into_os_string()
            .into_string()
            .map_err(|_| Error::invalid_params().data("Workspace path must be UTF-8"))?;
        let client = self.client().await?;

        let raw = match self
            .call_v3(&client, ControlRequest::Config(ConfigRequest::ListProviders))
            .await?
        {
            ControlResponse::Config(ConfigResponse::Providers { raw, .. }) => raw,
            other => {
                return Err(backend_error(format!(
                    "unexpected provider catalog reply: {other:?}"
                )));
            }
        };
        let catalog: ProfilesDocument =
            serde_json::from_str(raw.as_str()).map_err(backend_error)?;
        let selection = catalog.default_model_selection.ok_or_else(|| {
            Error::invalid_params()
                .data("Set a default model in QAQHarness before opening a Zed thread")
        })?;
        let created = match self
            .call_v3(
                &client,
                ControlRequest::Session(SessionRequest::Create {
                    title: None,
                    cwd: Some(cwd),
                    tool_mode: None,
                    model_selection: Some(core_model_selection(selection)),
                    custom_tools: None,
                    handoff_from: None,
                    backend: None,
                }),
            )
            .await?
        {
            ControlResponse::Session(SessionResponse::Created(summary)) => summary,
            other => {
                return Err(backend_error(format!(
                    "unexpected session create reply: {other:?}"
                )));
            }
        };
        let session_id = SessionId::new(created.session_id.as_str().to_owned());
        self.sessions
            .lock()
            .await
            .insert(session_id.clone(), Arc::new(Session::default()));
        Ok(NewSessionResponse::new(session_id))
    }

    pub(super) async fn session(&self, id: &SessionId) -> Result<Arc<Session>> {
        self.sessions
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| Error::invalid_params().data("Unknown QAQHarness session"))
    }

    pub(super) async fn prompt(
        &self,
        session: Arc<Session>,
        request: PromptRequest,
        connection: &agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Client>,
        cancellation: watch::Receiver<bool>,
    ) -> Result<PromptResponse> {
        session.tools.lock().await.clear();
        let result = self
            .prompt_inner(&session, request, connection, cancellation)
            .await;
        session.tools.lock().await.clear();
        result
    }

    pub(super) async fn prompt_inner(
        &self,
        session: &Arc<Session>,
        request: PromptRequest,
        connection: &agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Client>,
        mut cancellation: watch::Receiver<bool>,
    ) -> Result<PromptResponse> {
        let mut parts = Vec::new();
        let mut images = Vec::new();
        for block in request.prompt {
            match block {
                ContentBlock::Text(text) => parts.push(text.text),
                ContentBlock::Image(image) => images.push(image),
                _ => {
                    return Err(Error::invalid_params()
                        .data("This agent accepts text and image prompts only"));
                }
            }
        }
        let text = parts.join("\n");
        if text.trim().is_empty() {
            return Err(Error::invalid_params().data("Prompt is empty"));
        }
        let client = self.client().await?;
        let session_id = request.session_id;
        let core_session_id =
            CoreSessionId::new(session_id.to_string()).map_err(backend_error)?;

        let (mut events, attach_seq) =
            match attach_latest_session_stream(&client, &core_session_id).await {
                Ok(attached) => attached,
                Err(error) => {
                    self.evict_on_broken(&client, &error).await;
                    return Err(backend_error(error));
                }
            };
        if *cancellation.borrow() {
            return Ok(PromptResponse::new(StopReason::Cancelled));
        }

        let mut image_refs = Vec::with_capacity(images.len());
        for image in images {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .map_err(|error| backend_error(format!("invalid image data: {error}")))?;
            let hash = match client.upload_blob(&core_session_id, &bytes).await {
                Ok(hash) => hash,
                Err(error) => {
                    self.evict_on_broken(&client, &error).await;
                    return Err(backend_error(error));
                }
            };
            image_refs.push(ImageRefView {
                hash,
                len: bytes.len() as u64,
                mime_type: image.mime_type,
            });
        }
        let input_id = InputId::new(uuid::Uuid::new_v4().to_string()).map_err(backend_error)?;

        match self
            .call_v3(
                &client,
                ControlRequest::Command(CommandRequest::SendPrompt {
                    session_id: core_session_id.clone(),
                    input_id: input_id.clone(),
                    text,
                    attachments: vec![],
                    images: image_refs,
                }),
            )
            .await?
        {
            ControlResponse::Command(CommandResponse::Accepted { .. }) => {}
            other => {
                return Err(backend_error(format!("unexpected send reply: {other:?}")));
            }
        }

        let mut turn: Option<TurnId> = None;
        let mut cancel_sent = false;
        let mut unsupported_interaction = None;
        loop {
            if turn.is_some()
                && !cancel_sent
                && (*cancellation.borrow() || unsupported_interaction.is_some())
            {
                self.call_v3(
                    &client,
                    ControlRequest::Command(CommandRequest::CancelTurn {
                        session_id: core_session_id.clone(),
                    }),
                )
                .await?;
                cancel_sent = true;
            }
            let frame = tokio::select! {
                frame = events.next_frame() => match frame {
                    Ok(frame) => frame,
                    Err(error) => {
                        self.evict_on_broken(&client, &error).await;
                        return Err(backend_error(error));
                    }
                },
                changed = cancellation.changed() => {
                    changed.map_err(backend_error)?;
                    continue;
                }
            };
            match frame.event {
                SessionEvent::TurnStarted {
                    turn_id,
                    input_id: Some(id),
                    ..
                } if id == input_id => {
                    turn = Some(turn_id);
                }

                SessionEvent::AnswerDelta { text, .. } if turn.is_some() && !text.is_empty() => {
                    connection.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(text),
                        ))),
                    ))?;
                }
                SessionEvent::ReasoningDelta { text, .. }
                    if turn.is_some() && !text.is_empty() =>
                {
                    connection.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::AgentThoughtChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(text),
                        ))),
                    ))?;
                }
                SessionEvent::ToolArgumentsDelta {
                    tool_call_id,
                    tool_name,
                    delta,
                    lines_added,
                    lines_removed,
                    preview,
                    args_complete,
                    ..
                } if turn.is_some() => {
                    let key = tool_call_id.to_string();
                    let update = session
                        .tool_arguments_delta(
                            &key,
                            &tool_name,
                            &delta,
                            lines_added,
                            lines_removed,
                            preview.as_ref().and_then(|p| p.description.as_deref()),
                            preview.as_ref().and_then(|p| p.target_summary.as_deref()),
                            args_complete,
                        )
                        .await;
                    update.send(connection, &session_id)?;
                }
                SessionEvent::ToolCallUpdated { call, .. } if turn.is_some() => {
                    let update = session.tool_updated(&call, &client).await;
                    update.send(connection, &session_id)?;
                }
                SessionEvent::ToolOutputDelta {
                    tool_call_id,
                    text,
                    ..
                } if turn.is_some() => {
                    let mut tools = session.tools.lock().await;
                    let Some(record) = tools.get_mut(&tool_call_id.to_string()) else {
                        continue;
                    };
                    record.output.push_str(&text);
                    if record.output.len() - record.streamed < OUTPUT_STREAM_CHUNK {
                        continue;
                    }
                    let tail = output_tail(&record.output, OUTPUT_TAIL_LIMIT).to_owned();
                    record.streamed = record.output.len();
                    drop(tools);
                    connection.send_notification(SessionNotification::new(
                        session_id.clone(),
                        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                            AcpToolCallId::new(tool_call_id.to_string()),
                            ToolCallUpdateFields::new().content(vec![ToolCallContent::Content(
                                Content::new(ContentBlock::Text(TextContent::new(tail))),
                            )]),
                        )),
                    ))?;
                }
                SessionEvent::InteractionRequested { interaction, .. }
                    if turn.is_some()
                        && (interaction.turn_id.is_none() || interaction.turn_id == turn) =>
                {
                    match interaction.kind {
                        InteractionKind::Permission => {
                            let task = PermissionPrompt {
                                session_id: session_id.clone(),
                                core_session_id: core_session_id.clone(),
                                client: client.clone(),
                                connection: connection.clone(),
                            };
                            tokio::spawn(task.request(*interaction));
                        }
                        unsupported => unsupported_interaction = Some(unsupported),
                    }
                }
                SessionEvent::TurnFinished { turn_id, terminal, .. }
                    if turn.as_ref() == Some(&turn_id) =>
                {
                    if let Some(kind) = unsupported_interaction {
                        return Err(backend_error(format!(
                            "QAQHarness cannot surface {kind:?} interactions over ACP yet"
                        )));
                    }
                    let reason = match terminal {
                        TurnTerminal::Completed => StopReason::EndTurn,
                        TurnTerminal::Cancelled { .. } => StopReason::Cancelled,
                        TurnTerminal::Failed { message, .. } => {
                            return Err(backend_error(message));
                        }
                        TurnTerminal::Interrupted { .. } => {
                            return Err(backend_error("QAQHarness turn interrupted"));
                        }
                    };
                    return Ok(PromptResponse::new(reason));
                }

                SessionEvent::ResyncRequired { reason, .. } => {
                    return Err(backend_error(format!(
                        "session stream resync required: {reason:?}"
                    )));
                }
                SessionEvent::PromptBlocked { reason, .. }
                    if should_abort_on_prompt_blocked(
                        turn.is_some(),
                        frame.meta.seq,
                        attach_seq,
                    ) =>
                {
                    return Err(backend_error(format!("prompt blocked: {reason}")));
                }
                SessionEvent::SessionRemoved { .. } => {
                    return Err(backend_error("session was removed"));
                }
                _ => {}
            }
        }
    }
}


pub async fn run_stdio() -> Result<()> {
    let agent = Arc::new(AcpAgent::default());
    let sessions = agent.clone();
    let prompts = agent.clone();
    Agent
        .v1()
        .name("qaqh-acp")
        .on_receive_request(
            async |_: InitializeRequest, responder, _connection| {

                let agent_capabilities = AgentCapabilities::default()
                    .prompt_capabilities(PromptCapabilities::default().image(true));
                responder.respond(
                    InitializeResponse::new(ProtocolVersion::V1)
                        .agent_info(
                            Implementation::new("qaqh-acp", env!("CARGO_PKG_VERSION"))
                                .title("QAQHarness"),
                        )
                        .agent_capabilities(agent_capabilities),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, _connection| {
                responder.respond_with_result(sessions.create_session(request).await)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
                let session = match prompts.session(&request.session_id).await {
                    Ok(session) => session,
                    Err(error) => return responder.respond_with_error(error),
                };
                let Ok(prompt_guard) = session.prompt.clone().try_lock_owned() else {
                    return responder.respond_with_error(
                        Error::invalid_params().data("A prompt is already running"),
                    );
                };
                session.cancellation.send_replace(false);
                let cancellation = session.cancellation.subscribe();
                let agent = prompts.clone();
                let prompt_connection = connection.clone();

                connection.spawn(async move {
                    let _prompt_guard = prompt_guard;
                    responder.respond_with_result(
                        agent
                            .prompt(session, request, &prompt_connection, cancellation)
                            .await,
                    )
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notification: CancelNotification, _connection| {
                if let Ok(session) = agent.session(&notification.session_id).await {
                    session.cancellation.send_replace(true);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(Stdio::new())
        .await
}
