//! QAQHarness 的 ACP 桥实现:把 RingingV3 会话面映射为 Agent Client
//! Protocol,供 Zed 等 ACP 宿主经 stdio 使用。入口是 [`run_stdio`];
//! `qaqh-acp` 与 `qaqh-daemon acp` 两个可执行形态共用同一实现。
//!
//! v4.8 起 V2 HTTP/SSE 栈退役:连接走 [`V3Client::connect_local`](本地 IPC +
//! `daemon.endpoint`),控制面是 `ControlRequest` 一问一答,事实源是
//! `attach_session` 的 [`SessionEvent`] 流(与 `qaqh-gpui` 同构)。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AgentCapabilities, CancelNotification, Content, ContentBlock, ContentChunk, Implementation,
    InitializeRequest, InitializeResponse, NewSessionRequest, NewSessionResponse, PermissionOption,
    PermissionOptionId, PermissionOptionKind, PromptCapabilities, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, SessionId, SessionNotification,
    SessionUpdate, StopReason, TextContent, ToolCall as AcpToolCall, ToolCallContent,
    ToolCallId as AcpToolCallId, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind,
};
use agent_client_protocol::{Agent, Error, Result, Stdio};
use base64::Engine as _;
use qaqh_client::discovery::data_dir;
use qaqh_client::v3::{ClientError, SessionEventsStream, V3Client, YamuxTransport};
use qaqh_core_vocab::{
    ContentRef, InputId, PermissionGrantScope, SessionId as CoreSessionId, TurnId, TurnTerminal,
};
use qaqh_profile::ProfilesDocument;
use qaqh_ringing_v3::{
    CommandInteractionResolution, CommandRequest, CommandResponse, ConfigRequest, ConfigResponse,
    ControlRequest, ControlResponse, ImageRefView, InteractionDecisionKind, InteractionKind,
    InteractionView, PermissionRequestView, SessionEvent, SessionRequest, SessionResponse,
    ToolCallStatus as V3ToolCallStatus, ToolCallView,
};
use tokio::io::AsyncRead;
use tokio::sync::{Mutex, watch};

/// 具体连接句柄类型(`connect_local` 返回本地 IPC + yamux 传输)。
type Client = V3Client<YamuxTransport>;

/// 终态内容与流式更新的尾窗上限;替换语义下避免全量重发。
const OUTPUT_TAIL_LIMIT: usize = 8 * 1024;
/// 工具输出流式的最小新增量,低于该值不推送。
const OUTPUT_STREAM_CHUNK: usize = 2 * 1024;

#[derive(Default)]
struct AcpAgent {
    client: Mutex<Option<Arc<Client>>>,
    sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
}

#[derive(Default)]
struct Session {
    prompt: Arc<Mutex<()>>,
    cancellation: watch::Sender<bool>,
    /// 本回合内已建立卡片的工具调用（含参数仍在生成中的）:终态后移除。
    tools: Mutex<HashMap<String, ToolStream>>,
}

#[derive(Default)]
struct ToolStream {
    /// 参数 JSON 增量累积（`ToolArgumentsDelta.delta` 拼接;`args_complete` 后成文）。
    args: String,
    output: String,
    streamed: usize,
    /// 最近一次已发布的参数进度标题。V3 的行差心跳大多只改数字,同值就不再补发
    /// 一帧(ACP 的 tool_call_update 是替换语义,重复发只会让客户端重画)。
    progress_title: String,
    /// 卡片是否已建立(`ToolCall` 首帧已发)。
    established: bool,
    /// 权威标题(来自 `ToolCallUpdated` 的 Pending 视图)是否已定稿。
    title_finalized: bool,
}

/// 卡片动作:发一条 `ToolCall`(新建)或 `ToolCallUpdate`,或什么都不发。
/// 锁的获取/释放收在 [`Session`] 的助手方法里,调用方只负责发送。
enum CardUpdate {
    None,
    Call(AcpToolCall),
    Update(ToolCallUpdate),
}

impl CardUpdate {
    fn send(
        self,
        connection: &agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Client>,
        session_id: &SessionId,
    ) -> Result<()> {
        match self {
            Self::None => Ok(()),
            Self::Call(call) => connection.send_notification(SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCall(call),
            )),
            Self::Update(update) => connection.send_notification(SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCallUpdate(update),
            )),
        }
    }
}

/// V2 的 `RingingV2ClientKind::Acp` 标签随栈退役;实例身份改由
/// `client_instance_id` 自报(`qaqh-acp-{pid}-{uuid}`)。
fn client_instance_id() -> String {
    format!(
        "qaqh-acp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    )
}

/// 渠道口径与 daemon 同源(`QAQH_CHANNEL` → dev/stable),`connect_local`
/// 用它校验 `daemon.endpoint`。
fn daemon_channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

/// `qaqh-profile` 目录文档里的模型选择(qaqh-types 形状)→ V3 线缆形状
/// (qaqh-core-vocab)。两型字段一一对应;V2 命令面直接吃 types 形状,而
/// `SessionRequest::Create` 吃 core_vocab 形状,这里是显式桥接点。
fn core_model_selection(
    selection: qaqh_profile::ModelSelection,
) -> qaqh_core_vocab::ModelSelection {
    qaqh_core_vocab::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_core_vocab::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
        },
    }
}

fn is_connection_broken(error: &ClientError) -> bool {
    matches!(
        error,
        ClientError::Transport(_) | ClientError::Frame(_) | ClientError::HandshakeTimeout
    )
}

fn should_abort_on_prompt_blocked(turn_started: bool, frame_seq: u64, attach_seq: u64) -> bool {
    !turn_started && frame_seq > attach_seq
}

async fn attach_latest_session_stream(
    client: &Client,
    session_id: &CoreSessionId,
) -> std::result::Result<(SessionEventsStream<impl AsyncRead + Unpin>, u64), ClientError> {
    let snapshot = match client
        .call(ControlRequest::Session(SessionRequest::GetSessionSnapshot {
            session_id: session_id.clone(),
            tail_blocks: 1,
            tail_turns: 1,
        }))
        .await?
    {
        ControlResponse::Session(SessionResponse::Snapshot(snapshot)) => snapshot,
        other => {
            return Err(ClientError::Protocol(format!(
                "unexpected session snapshot reply: {other:?}"
            )));
        }
    };
    let events = client.attach_session(session_id, snapshot.seq).await?;
    let attach_seq = events.attach().seq;
    Ok((events, attach_seq))
}

impl AcpAgent {
    async fn invalidate_client(&self, stale: &Arc<Client>) {
        let mut slot = self.client.lock().await;
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, stale))
        {
            *slot = None;
        }
    }

    async fn evict_on_broken(&self, client: &Arc<Client>, error: &ClientError) {
        if is_connection_broken(error) {
            self.invalidate_client(client).await;
        }
    }

    async fn call_v3(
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

    /// 连接句柄(懒建):桥由 Zed 拉起,daemon 可能还没跑,
    /// `launch_if_missing = true` 按发现规则自拉起。
    async fn client(&self) -> Result<Arc<Client>> {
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

    async fn create_session(&self, request: NewSessionRequest) -> Result<NewSessionResponse> {
        let cwd = request
            .cwd
            .into_os_string()
            .into_string()
            .map_err(|_| Error::invalid_params().data("Workspace path must be UTF-8"))?;
        let client = self.client().await?;
        // 目录与默认模型:V3 走 Config 域(ListProviders 返回权威文档原文)。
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

    async fn session(&self, id: &SessionId) -> Result<Arc<Session>> {
        self.sessions
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| Error::invalid_params().data("Unknown QAQHarness session"))
    }

    async fn prompt(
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

    async fn prompt_inner(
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
        // V3 与 V2 同一约束:先 attach 事件流再发输入,快回合才不会跑出窗口外;
        // 游标从最新快照 seq 起订,避免超过 4096 帧回放环后陷入 CursorGap 死局。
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
        // 图片:先上传内容寻址 blob,再以 `ImageRefView` 引用进 SendPrompt
        // (协议禁止 base64 内联上会话线缆)。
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
        // SendPrompt 的同步回执本身就是回执(Accepted = 已入队,回合开始由
        // `TurnStarted` 宣告),V2 的 command_status 轮询不再需要。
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
                // V3 的 Answer/ReasoningDelta 是**纯增量**(V2 MessageDelta 是累计
                // 全文),直接透传即可,无需 strip_prefix 去重。同会话单活跃回合,
                // 卡在回合窗口内收到的增量必属本回合。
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
                            tokio::spawn(task.request(interaction));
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
                // 状态真相受损或输入被挡:显式失败,绝不挂着假装在等。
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

impl Session {
    /// 参数流增量:累积参数文本;行差估算(V3 仅写工具携带)先行出进度卡片;
    /// `args_complete` 后以权威标题定稿(卡片未建立则在此建立,对齐 V2 的
    /// `ToolDeclared` 语义)。
    async fn tool_arguments_delta(
        &self,
        call_id: &str,
        tool_name: &str,
        delta: &str,
        lines_added: Option<u32>,
        lines_removed: Option<u32>,
        args_complete: bool,
    ) -> CardUpdate {
        let mut tools = self.tools.lock().await;
        let record = tools.entry(call_id.to_string()).or_default();
        record.args.push_str(delta);
        if let (Some(added), Some(removed)) = (lines_added, lines_removed) {
            let title = format!("{tool_name} +{added} −{removed} lines");
            if record.progress_title == title {
                return CardUpdate::None;
            }
            record.progress_title = title.clone();
            let fresh = !record.established;
            record.established = true;
            drop(tools);
            return if fresh {
                CardUpdate::Call(
                    AcpToolCall::new(AcpToolCallId::new(call_id.to_string()), title)
                        .name(tool_name.to_string())
                        .kind(tool_kind(tool_name))
                        .status(ToolCallStatus::Pending),
                )
            } else {
                CardUpdate::Update(ToolCallUpdate::new(
                    AcpToolCallId::new(call_id.to_string()),
                    ToolCallUpdateFields::new().title(title),
                ))
            };
        }
        if args_complete {
            let args_value = serde_json::from_str::<serde_json::Value>(&record.args).ok();
            let title = tool_title(tool_name, args_value.as_ref());
            if !record.established {
                record.established = true;
                let mut call =
                    AcpToolCall::new(AcpToolCallId::new(call_id.to_string()), title)
                        .name(tool_name.to_string())
                        .kind(tool_kind(tool_name))
                        .status(ToolCallStatus::Pending);
                if let Some(args) = args_value {
                    call = call.raw_input(args);
                }
                drop(tools);
                return CardUpdate::Call(call);
            }
            if record.progress_title != title {
                record.progress_title = title.clone();
                let mut fields = ToolCallUpdateFields::new().title(title);
                if let Some(args) = args_value {
                    fields = fields.raw_input(args);
                }
                drop(tools);
                return CardUpdate::Update(ToolCallUpdate::new(
                    AcpToolCallId::new(call_id.to_string()),
                    fields,
                ));
            }
        }
        CardUpdate::None
    }

    /// 权威工具视图:Pending 定稿标题/输入,Running 转 InProgress,
    /// 终态收口卡片(输出经 blob 回读,code_delta 出徽标与文件定位)。
    async fn tool_updated(&self, call: &ToolCallView, client: &Client) -> CardUpdate {
        let key = call.tool_call_id.to_string();
        match call.status {
            V3ToolCallStatus::Pending => {
                let args_value = inline_args(call.args.as_ref());
                let title = tool_title(&call.tool_name, args_value.as_ref());
                let mut tools = self.tools.lock().await;
                let Some(record) = tools.get_mut(&key) else {
                    // 卡片未建立(无参数流的 read/grep 一类):以此视图建立。
                    tools.insert(
                        key.clone(),
                        ToolStream {
                            established: true,
                            title_finalized: true,
                            ..Default::default()
                        },
                    );
                    drop(tools);
                    let mut card = AcpToolCall::new(AcpToolCallId::new(key), title)
                        .name(call.tool_name.clone())
                        .kind(tool_kind(&call.tool_name))
                        .status(ToolCallStatus::Pending);
                    if let Some(args) = args_value {
                        card = card.raw_input(args);
                    }
                    return CardUpdate::Call(card);
                };
                if record.title_finalized {
                    return CardUpdate::None;
                }
                record.title_finalized = true;
                if let Some(args) = args_value.as_ref() {
                    record.args = args.to_string();
                }
                drop(tools);
                let mut fields = ToolCallUpdateFields::new()
                    .title(title)
                    .kind(tool_kind(&call.tool_name))
                    .status(ToolCallStatus::Pending);
                if let Some(args) = args_value {
                    fields = fields.raw_input(args);
                }
                CardUpdate::Update(ToolCallUpdate::new(AcpToolCallId::new(key), fields))
            }
            V3ToolCallStatus::Running => CardUpdate::Update(ToolCallUpdate::new(
                AcpToolCallId::new(key),
                ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
            )),
            // AwaitingInteraction 由权限卡片呈现;Cancelling 无 ACP 对应;
            // 终态由下方分支表达。
            V3ToolCallStatus::AwaitingInteraction | V3ToolCallStatus::Cancelling => {
                CardUpdate::None
            }
            terminal => {
                let declared = {
                    let mut tools = self.tools.lock().await;
                    tools.remove(&key).is_some()
                };
                if !declared {
                    return CardUpdate::None;
                }
                let mut text = resolve_output(client, call.output.as_ref()).await;
                if call.output_truncated {
                    text.push_str("\n(output truncated by QAQHarness)");
                }
                let (status, failure) = match terminal {
                    V3ToolCallStatus::Succeeded => (ToolCallStatus::Completed, None),
                    V3ToolCallStatus::Failed => (ToolCallStatus::Failed, Some("failed".to_owned())),
                    V3ToolCallStatus::Cancelled => {
                        (ToolCallStatus::Failed, Some("cancelled".to_owned()))
                    }
                    _ => (ToolCallStatus::Failed, Some("interrupted".to_owned())),
                };
                if let Some(failure) = failure {
                    if text.is_empty() {
                        text = failure;
                    } else {
                        text = format!("{failure}\n{text}");
                    }
                }
                let mut fields = ToolCallUpdateFields::new().status(status);
                if let Some(delta) = &call.code_delta {
                    let mut title =
                        format!("+{} −{} lines", delta.lines_added, delta.lines_removed);
                    if delta.files_created > 0 {
                        title.push_str(&format!(", {} created", delta.files_created));
                    }
                    if delta.files_deleted > 0 {
                        title.push_str(&format!(", {} deleted", delta.files_deleted));
                    }
                    if let Some(file) = &delta.file {
                        title.push_str(&format!(" ({file})"));
                        fields =
                            fields.locations(vec![ToolCallLocation::new(PathBuf::from(file))]);
                    }
                    fields = fields.title(title);
                }
                if !text.is_empty() {
                    fields = fields.content(vec![ToolCallContent::Content(Content::new(
                        ContentBlock::Text(TextContent::new(
                            output_tail(&text, OUTPUT_TAIL_LIMIT).to_owned(),
                        )),
                    ))]);
                }
                CardUpdate::Update(ToolCallUpdate::new(AcpToolCallId::new(key), fields))
            }
        }
    }
}

/// 把 `InteractionKind::Permission` 呈现为 Zed 的审批卡片,并把用户决定
/// 回写为 `RespondInteraction`。
struct PermissionPrompt {
    session_id: SessionId,
    core_session_id: CoreSessionId,
    client: Arc<Client>,
    connection: agent_client_protocol::v1::ConnectionTo<agent_client_protocol::Client>,
}

impl PermissionPrompt {
    async fn request(self, interaction: InteractionView) {
        if let Err(error) = self.request_permission(interaction).await {
            // 审批失败不终结回合:工具保持等待,由交互超时/回合取消兜底。
            eprintln!("[qaqh-acp] permission request failed: {error}");
        }
    }

    async fn request_permission(self, interaction: InteractionView) -> Result<()> {
        let call_id = interaction
            .tool_call_id
            .ok_or_else(|| backend_error("Permission interaction without a tool call"))?;
        // V3 结构化权限详情(`PermissionRequestView`),不再解析内联 JSON 字符串。
        let details = interaction
            .permission
            .clone()
            .ok_or_else(|| backend_error("Permission interaction without structured details"))?;
        let mut title = details.tool_name.clone();
        if let Some(summary) = &details.action_summary {
            title.push_str(" — ");
            title.push_str(summary);
        }
        let mut fields = ToolCallUpdateFields::new()
            .status(ToolCallStatus::Pending)
            .title(title)
            .content(vec![ToolCallContent::Content(Content::new(
                ContentBlock::Text(TextContent::new(permission_text(&details))),
            ))]);
        if !details.paths.is_empty() {
            fields = fields.locations(
                details
                    .paths
                    .iter()
                    .map(|path| ToolCallLocation::new(PathBuf::from(path)))
                    .collect::<Vec<_>>(),
            );
        }
        let options = interaction
            .choices
            .iter()
            .filter_map(|choice| {
                let kind = match choice.decision {
                    InteractionDecisionKind::Approved => PermissionOptionKind::AllowOnce,
                    InteractionDecisionKind::ApprovedForSession => PermissionOptionKind::AllowAlways,
                    InteractionDecisionKind::Rejected => PermissionOptionKind::RejectOnce,
                    // Answered/Dismissed 不属于权限交互,出现即不该展示。
                    _ => return None,
                };
                Some(PermissionOption::new(
                    PermissionOptionId::new(decision_id(choice.decision)),
                    choice.label.clone(),
                    kind,
                ))
            })
            .collect::<Vec<_>>();
        let response = self
            .connection
            .send_request(RequestPermissionRequest::new(
                self.session_id.clone(),
                ToolCallUpdate::new(AcpToolCallId::new(call_id.to_string()), fields),
                options,
            ))
            // block_task:SentRequest 不能在 dispatch 循环内 await,
            // 本方法只在独立 spawn 的任务里运行。
            .block_task()
            .await
            .map_err(backend_error)?;
        // 回合取消时 Zed 必答 cancelled;取消已由 CancelTurn 传达,无需回写。
        if let RequestPermissionOutcome::Selected(selected) = response.outcome {
            let option_id = selected.option_id.0.as_ref();
            let resolution = match option_id {
                "approved" => CommandInteractionResolution::Approve {
                    scope: PermissionGrantScope::Once,
                },
                "approved_for_session" => CommandInteractionResolution::Approve {
                    scope: PermissionGrantScope::Session,
                },
                _ => CommandInteractionResolution::Reject {
                    text: "rejected by user".to_string(),
                },
            };
            self.client
                .call(ControlRequest::Command(CommandRequest::RespondInteraction {
                    session_id: self.core_session_id.clone(),
                    interaction_id: interaction.interaction_id,
                    resolution,
                }))
                .await
                .map_err(backend_error)?;
        }
        Ok(())
    }
}

/// 工具终态输出:Inline 直取;Windowed 给预览;Blob 经 daemon 回读并校验;
/// 二进制只报大小。
async fn resolve_output(client: &Client, output: Option<&ContentRef>) -> String {
    match output {
        None => String::new(),
        Some(ContentRef::Inline { text }) => text.clone(),
        Some(ContentRef::Windowed { preview, .. }) => preview.clone(),
        Some(ContentRef::Blob { hash, .. }) => match client.fetch_blob(hash).await {
            Ok(bytes) => match String::from_utf8(bytes.to_vec()) {
                Ok(text) => text,
                Err(error) => format!("[binary output: {} bytes]", error.into_bytes().len()),
            },
            Err(_) => "[output unavailable]".to_owned(),
        },
    }
}

/// 工具视图里的参数引用:Inline 直接解析;Blob/Windowed 不为画卡片去拉全文
/// (权威参数文本已由 `ToolArgumentsDelta` 增量累积在卡片记录里)。
fn inline_args(args: Option<&ContentRef>) -> Option<serde_json::Value> {
    match args {
        Some(ContentRef::Inline { text }) => serde_json::from_str(text).ok(),
        _ => None,
    }
}

fn output_tail(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.get(start..).unwrap_or(text)
}

fn tool_kind(tool_name: &str) -> ToolKind {
    let name = tool_name.to_ascii_lowercase();
    if name.contains("search")
        || name.contains("grep")
        || name.contains("glob")
        || name.contains("find")
    {
        ToolKind::Search
    } else if name.contains("read") || name.contains("list") || name.contains("open") {
        ToolKind::Read
    } else if name.contains("write")
        || name.contains("edit")
        || name.contains("patch")
        || name.contains("apply")
        || name.contains("create")
    {
        ToolKind::Edit
    } else if name.contains("delete") || name.contains("remove") {
        ToolKind::Delete
    } else if name.contains("move") || name.contains("rename") {
        ToolKind::Move
    } else if name.contains("fetch") || name.contains("http") || name.contains("download") {
        ToolKind::Fetch
    } else if name.contains("think") || name.contains("plan") || name.contains("todo") {
        ToolKind::Think
    } else if name.contains("exec")
        || name.contains("bash")
        || name.contains("shell")
        || name.contains("cmd")
        || name.contains("pty")
        || name.contains("run")
    {
        ToolKind::Execute
    } else {
        ToolKind::Other
    }
}

const TITLE_KEYS: [&str; 7] = [
    "path", "command", "file", "url", "query", "pattern", "skill",
];

fn tool_title(tool_name: &str, args: Option<&serde_json::Value>) -> String {
    let Some(serde_json::Value::Object(fields)) = args else {
        return tool_name.to_owned();
    };
    for key in TITLE_KEYS {
        if let Some(serde_json::Value::String(value)) = fields.get(key) {
            let value: String = value.chars().take(96).collect();
            return format!("{tool_name}: {value}");
        }
    }
    tool_name.to_owned()
}

fn decision_id(decision: InteractionDecisionKind) -> &'static str {
    match decision {
        InteractionDecisionKind::Approved => "approved",
        InteractionDecisionKind::ApprovedForSession => "approved_for_session",
        InteractionDecisionKind::Rejected => "rejected",
        InteractionDecisionKind::Answered => "answered",
        InteractionDecisionKind::Dismissed => "dismissed",
    }
}

fn permission_text(details: &PermissionRequestView) -> String {
    let mut text = format!(
        "Reason: {}\nConsequence: {}\nRisk: {} (level {})",
        details.reason, details.consequence, details.risk, details.level
    );
    if let Some(justification) = details.justification.as_deref()
        && !justification.is_empty()
    {
        text.push_str(&format!("\nJustification: {justification}"));
    }
    if !details.paths.is_empty() {
        text.push_str("\nPaths:");
        for path in &details.paths {
            text.push_str(&format!("\n- {path}"));
        }
    }
    text
}

fn backend_error(error: impl std::fmt::Display) -> Error {
    Error::internal_error().data(error.to_string())
}

/// Zed 等 ACP 宿主以 stdio 子进程方式拉起本桥:stdout 是 JSON-RPC 协议通道,
/// 任何诊断只允许走 stderr(或 daemon 的文件日志)。
pub async fn run_stdio() -> Result<()> {
    let agent = Arc::new(AcpAgent::default());
    let sessions = agent.clone();
    let prompts = agent.clone();
    Agent
        .v1()
        .name("qaqh-acp")
        .on_receive_request(
            async |_: InitializeRequest, responder, _connection| {
                // 声明图片能力:prompt() 已实现 ContentBlock::Image → 上传 blob,
                // 不声明 Zed 会在客户端侧拒发图片。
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
                // Keep the dispatcher free to receive session/cancel during the turn.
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

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_core_vocab::{ActivityState, ToolMode};
    use qaqh_ringing_v3::{
        ClientCredential, ClientHello, ClientKind, ControlCall, ControlReply, DeliveryClass,
        FrameMeta, PROTOCOL_REV, ServerHello, SessionEventFrame, SessionSnapshot, StreamAttach,
        StreamKind,
    };
    use qaqh_v3_transport::duplex::duplex_pair;
    use qaqh_v3_transport::{MuxConfig, MuxTransport, read_frame, write_frame};

    async fn connect_mock_client(
        build_id: &str,
    ) -> (Arc<Client>, tokio::task::JoinHandle<()>) {
        let (client_transport, server_transport) = duplex_pair(MuxConfig::default());
        let build_id = build_id.to_string();
        let server_task = tokio::spawn(async move {
            let mut control = server_transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut control).await.expect("kind");
            assert!(matches!(kind, StreamKind::Control));
            let _hello: ClientHello = read_frame(&mut control).await.expect("hello");
            write_frame(
                &mut control,
                &ServerHello::Accepted {
                    server_instance_id: format!("srv-{build_id}"),
                    build_id,
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");
            // Keep control stream open until client drops.
            let _ = read_frame::<_, ControlCall>(&mut control).await;
        });
        let hello = ClientHello::new(
            "acp-test-instance",
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: "tester".to_string(),
            },
        );
        let client = V3Client::connect(client_transport, hello)
            .await
            .expect("connect mock");
        (Arc::new(client), server_task)
    }

    #[tokio::test]
    async fn attach_latest_session_stream_uses_snapshot_seq_to_avoid_cursor_gap() {
        let (client_transport, server_transport) = duplex_pair(MuxConfig::default());
        let session_id = CoreSessionId::new("ses-acp-cursor").expect("id");
        let expected_session = session_id.clone();

        let server_task = tokio::spawn(async move {
            let mut control = server_transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut control).await.expect("kind");
            assert!(matches!(kind, StreamKind::Control));
            let _hello: ClientHello = read_frame(&mut control).await.expect("hello");
            write_frame(
                &mut control,
                &ServerHello::Accepted {
                    server_instance_id: "srv-1".to_string(),
                    build_id: "4.8.0".to_string(),
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");

            let call: ControlCall = read_frame(&mut control).await.expect("snapshot call");
            match call.request {
                ControlRequest::Session(SessionRequest::GetSessionSnapshot {
                    session_id, ..
                }) => {
                    assert_eq!(session_id, expected_session);
                }
                other => panic!("expected GetSessionSnapshot, got {other:?}"),
            }
            let snapshot = SessionSnapshot {
                session_id: expected_session.clone(),
                title: None,
                workspace_id: None,
                cwd: None,
                archived: false,
                settings_revision: 1,
                model_selection: None,
                activity: ActivityState::Idle,
                timeline_epoch: 1,
                seq: 5000,
                turns: vec![],
                tail_blocks: vec![],
                tool_calls: vec![],
                pending_interactions: vec![],
                exec_sessions: vec![],
                subagents: vec![],
                goal: None,
                pinned_compaction: None,
                tool_mode: ToolMode::Standard,
                custom_tools: vec![],
                handoff_from: None,
                created_at_ms: 1,
            };
            write_frame(
                &mut control,
                &ControlReply {
                    command_id: call.command_id,
                    response: ControlResponse::Session(SessionResponse::Snapshot(Box::new(
                        snapshot,
                    ))),
                },
            )
            .await
            .expect("snapshot reply");

            let mut events = server_transport.accept_bi().await.expect("events stream");
            let stream_kind: StreamKind = read_frame(&mut events).await.expect("stream kind");
            assert_eq!(
                stream_kind,
                StreamKind::SessionEvents {
                    session_id: expected_session.clone(),
                    since_seq: 5000,
                },
                "must subscribe from snapshot seq instead of 0"
            );
            write_frame(
                &mut events,
                &StreamAttach {
                    stream: stream_kind,
                    seq: 5000,
                    timeline_epoch: 1,
                },
            )
            .await
            .expect("stream attach");
            write_frame(
                &mut events,
                &SessionEventFrame {
                    meta: FrameMeta {
                        seq: 5001,
                        server_ts_ms: 10,
                        delivery: DeliveryClass::Reliable,
                    },
                    event: SessionEvent::CatalogChanged {
                        session_id: expected_session,
                    },
                },
            )
            .await
            .expect("live frame");
            let _ = read_frame::<_, ControlCall>(&mut control).await;
        });

        let hello = ClientHello::new(
            "acp-test-instance",
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: "tester".to_string(),
            },
        );
        let client = V3Client::connect(client_transport, hello)
            .await
            .expect("connect");
        let (mut stream, attach_seq) = attach_latest_session_stream(&client, &session_id)
            .await
            .expect("attach latest");
        assert_eq!(attach_seq, 5000);
        let frame = stream.next_frame().await.expect("live frame");
        assert_eq!(frame.meta.seq, 5001);
        drop(stream);
        drop(client);
        server_task.await.expect("server task");
    }

    #[test]
    fn prompt_blocked_guard_ignores_stale_replay_and_aborts_on_fresh_block() {
        assert!(!should_abort_on_prompt_blocked(false, 10, 10));
        assert!(!should_abort_on_prompt_blocked(false, 9, 10));
        assert!(should_abort_on_prompt_blocked(false, 11, 10));
        assert!(!should_abort_on_prompt_blocked(true, 11, 10));
    }

    #[tokio::test]
    async fn invalidate_client_only_evicts_matching_arc() {
        let (client_a, task_a) = connect_mock_client("a").await;
        let (client_b, task_b) = connect_mock_client("b").await;
        let agent = AcpAgent::default();

        {
            let mut slot = agent.client.lock().await;
            *slot = Some(client_b.clone());
        }
        agent.invalidate_client(&client_a).await;
        {
            let slot = agent.client.lock().await;
            let cached = slot.as_ref().expect("client_b must remain cached");
            assert!(Arc::ptr_eq(cached, &client_b));
        }

        agent.invalidate_client(&client_b).await;
        assert!(agent.client.lock().await.is_none());

        drop(client_a);
        drop(client_b);
        task_a.await.expect("task_a");
        task_b.await.expect("task_b");
    }
}
