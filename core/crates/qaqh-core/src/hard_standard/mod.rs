
#![allow(clippy::unwrap_used)]

pub(crate) mod aging;
pub(crate) mod batch;
pub(crate) mod concurrency;
pub(crate) mod flood;
pub(crate) mod e2e;
pub(crate) use e2e::tool_args_delta;
pub(crate) mod faults;
pub(crate) mod probe;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use qaqh_client::v3::{SessionEventsStream, V3Client};
use qaqh_engine::QaqhService;
use qaqh_protocol::{
    CommandRequest, ControlRequest, InputId, SessionEvent, SessionEventFrame, SessionId,
};
use qaqh_session::RingingHub;
use qaqh_transport::{MuxTransport, YamuxTransport, bind_local_ipc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::ringing_state::{DeviceRegistry, PendingCommandStore, pairing::PairingTable};
use crate::v3_bridge::RealBackend;
use crate::v3_server::state::{ServerConfig, ServerState};

type BiStream = <YamuxTransport as MuxTransport>::BiStream;

pub(crate) type Events = SessionEventsStream<BiStream>;

static ENV_LOCK: Mutex<()> = Mutex::new(());

pub(crate) struct EnvGuard {
    _pin: qaqh_config_schema::platform::DataRootOverride,
    _lock: MutexGuard<'static, ()>,
}

impl EnvGuard {
    pub(crate) fn acquire(data_dir: &Path) -> Self {
        Self::install(data_dir)
    }

    pub(crate) fn acquire_test_root(data_dir: &Path) -> Self {
        Self::install(data_dir)
    }

    fn install(data_dir: &Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let pin = qaqh_config_schema::platform::push_data_root(data_dir).expect("pin data root");
        Self { _pin: pin, _lock: lock }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ScriptedReply {
    pub(crate) frames: Vec<String>,
    pub(crate) gap: Duration,
    pub(crate) abort_after: Option<usize>,
}

impl ScriptedReply {
    pub(crate) fn sse(frames: Vec<String>, gap: Duration) -> Self {
        Self {
            frames,
            gap,
            abort_after: None,
        }
    }

    pub(crate) fn chat_stop() -> Vec<String> {
        vec![
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n".to_string(),
            "data: [DONE]\n\n".to_string(),
        ]
    }

    pub(crate) fn text(text: &str) -> String {
        format!("data: {}\n\n", chat_delta(serde_json::json!({ "content": text })))
    }

    pub(crate) fn reasoning(text: &str) -> String {
        format!(
            "data: {}\n\n",
            chat_delta(serde_json::json!({ "reasoning_content": text }))
        )
    }

    pub(crate) fn tool_call(index: u32, id: &str, name: &str, args: &str) -> String {
        format!(
            "data: {}\n\n",
            chat_delta(serde_json::json!({
                "tool_calls": [{
                    "index": index,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args }
                }]
            }))
        )
    }
}

fn chat_delta(delta: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "choices": [{ "index": 0, "delta": delta }] })
}

pub(crate) struct MockProvider {
    pub(crate) url: String,
    pub(crate) requests: Arc<Mutex<Vec<String>>>,
}

impl MockProvider {
    pub(crate) async fn start(replies: Vec<ScriptedReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock provider");
        let addr = listener.local_addr().expect("mock provider addr");
        let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
        let requests = Arc::new(Mutex::new(Vec::new()));

        let captured = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let queue = Arc::clone(&queue);
                let requests = Arc::clone(&captured);
                tokio::spawn(async move {
                    serve_mock_request(stream, queue, requests).await;
                });
            }
        });

        Self {
            url: format!("http://{addr}/v1"),
            requests,
        }
    }

    pub(crate) fn request_count(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }
}

async fn serve_mock_request(
    mut stream: TcpStream,
    queue: Arc<Mutex<VecDeque<ScriptedReply>>>,
    requests: Arc<Mutex<Vec<String>>>,
) {
    let Some(head) = read_http_head(&mut stream).await else {
        return;
    };
    let body = read_http_body(&mut stream, &head).await.unwrap_or_default();
    requests
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(body);

    let reply = {
        let mut queue = queue.lock().unwrap_or_else(|error| error.into_inner());
        match queue.len() {
            0 => return,
            1 => queue.front().cloned().expect("single reply"),
            _ => queue.pop_front().expect("queued reply"),
        }
    };

    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
    if stream.write_all(header.as_bytes()).await.is_err() {
        return;
    }
    for (index, frame) in reply.frames.iter().enumerate() {
        if stream.write_all(frame.as_bytes()).await.is_err() {
            return;
        }
        if stream.flush().await.is_err() {
            return;
        }
        if reply.abort_after == Some(index) {
            let _ = stream.shutdown().await;
            return;
        }
        if !reply.gap.is_zero() {
            tokio::time::sleep(reply.gap).await;
        }
    }
    let _ = stream.shutdown().await;
}

async fn read_http_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
        if buf.windows(4).any(|window| window == b"\r\n\r\n") {
            return String::from_utf8(buf).ok();
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    }
}

async fn read_http_body(stream: &mut TcpStream, head: &str) -> Option<String> {
    let content_length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    });
    let Some(length) = content_length else {
        return Some(String::new());
    };
    let already = head.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
    let mut body = already.into_bytes();
    while body.len() < length {
        let mut chunk = vec![0u8; (length - body.len()).min(8192)];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(String::from_utf8_lossy(&body).into_owned())
}

pub(crate) async fn seed_chat_provider(service: &QaqhService, base_url: &str) {
        use qaqh_engine::service::providers::{ProviderUpsertDto, SecretWrite};

        let revision = service
            .provider_catalog()
            .expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        service
            .provider_upsert(
                "hs-provider",
                &ProviderUpsertDto {
                    name: "Hard Standard Provider".to_string(),
                    base_url: base_url.to_string(),
                    wire: qaqh_config_schema::provider::Wire::Chat,
                    credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                    api_key: SecretWrite::Set("sk-hard-standard".to_string()),
                    headers: Default::default(),
                    compat: None,
                },
                Some(revision),
            )
            .await
            .expect("provider_upsert");

        let revision = service
            .provider_catalog()
            .expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        service
            .provider_model_upsert(
                "hs-provider",
                "hs-model",
                Some(revision),
                qaqh_config_schema::profile::ModelDef::default(),
            )
            .await
            .expect("provider_model_upsert");

        let revision = service
            .provider_catalog()
            .expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        service
            .set_default_model_selection(
                Some(revision),
                qaqh_config_schema::profile::ModelSelection {
                    provider_id: "hs-provider".into(),
                    model_id: "hs-model".into(),
                    options: Default::default(),
                },
            )
            .await
            .expect("set_default_model_selection");
    }


pub(crate) struct Harness {
    _env: EnvGuard,
    pub(crate) dir: tempfile::TempDir,
    pub(crate) service: QaqhService,
    pub(crate) client: Arc<V3Client<YamuxTransport>>,
    socket: std::path::PathBuf,
    stop: watch::Sender<bool>,
    server: Option<tokio::task::JoinHandle<Result<(), crate::v3_server::error::ServerError>>>,
}

impl Harness {
    pub(crate) async fn start() -> Self {
        Self::start_with_config("").await
    }

    pub(crate) async fn start_with_config(config_toml: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = EnvGuard::acquire(dir.path());
        if !config_toml.is_empty() {
            std::fs::write(dir.path().join("config.toml"), config_toml).expect("seed config.toml");
        }
        let data_dir = dir.path().to_path_buf();
        let service = QaqhService::init(data_dir.clone());

        let hub = Arc::new(RingingHub::with_database(
            "hs-epoch",
            Arc::clone(service.owners().db()),
        ));
        service.attach_ringing(Arc::clone(&hub));
        let devices = Arc::new(DeviceRegistry::new(Arc::clone(service.owners().db())));
        let config = ServerConfig {
            build_id: "hs-build".to_string(),
            server_instance_id: "hs-instance".to_string(),
            channel: "dev".to_string(),
            ..Default::default()
        };
        let os_user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "hs-user".to_string());
        let state = ServerState::new(config, os_user.clone());
        let backend = RealBackend::new(
            service.clone(),
            Arc::clone(&state),
            hub,
            Arc::new(Mutex::new(PairingTable::new())),
            devices,
            watch::channel(false).0,
            Arc::new(Mutex::new(PendingCommandStore::new(Arc::clone(
                service.owners().db(),
            )))),
        )
        .await
        .expect("real backend");

        let socket = crate::v3_bridge::local_ipc_path(&data_dir);
        let endpoint =
            crate::v3_server::endpoint::local_ipc_endpoint(&state.config, socket.to_string_lossy());
        crate::v3_server::endpoint::publish(&data_dir, &endpoint).expect("publish endpoint");
        let mut listener = bind_local_ipc(&socket).await.expect("bind UDS");
        let (stop, _) = watch::channel(false);
        let mut stop_rx = stop.subscribe();
        let server_state = Arc::clone(&state);
        let server_backend = backend.clone();
        let server = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => break,
                    accepted = listener.accept() => {
                        let Ok(transport) = accepted else { break };
                        let state = Arc::clone(&server_state);
                        let backend = server_backend.clone();
                        connections.spawn(async move {
                            let _ = crate::v3_server::V3Server::with_backend(transport, state, backend)
                                .serve()
                                .await;
                        });
                    }
                }
            }
            connections.shutdown().await;
            Ok(())
        });

        let client = V3Client::connect_local(
            &data_dir,
            Some("hs-build"),
            "dev",
            "hs-client",
            false,
        )
        .await
        .expect("connect_local");

        Self {
            _env: env,
            dir,
            socket,
            stop,
            service,
            client: Arc::new(client),
            server: Some(server),
        }
    }

    pub(crate) async fn connect_raw(&self) -> (qaqh_transport::YamuxTransport, qaqh_transport::MuxStream) {
        let transport = qaqh_transport::connect_local_ipc(&self.socket)
            .await
            .expect("connect raw local IPC");
        let stream = transport.open_bi().await.expect("open raw control stream");
        (transport, stream)
    }

    pub(crate) async fn connect_client(
        &self,
        instance: &str,
        client_id: &str,
    ) -> V3Client<YamuxTransport> {
        V3Client::connect_local(self.dir.path(), Some("hs-build"), "dev", client_id, false)
            .await
            .unwrap_or_else(|error| panic!("connect_client({instance}): {error:?}"))
    }

    pub(crate) fn workspace(&self) -> std::path::PathBuf {
        self.dir.path().join("workspace")
    }

    pub(crate) async fn seed_chat_provider(&self, base_url: &str) {
        seed_chat_provider(&self.service, base_url).await;
    }

    pub(crate) fn insert_session(&self, session_raw: &str, title: &str) {
        let cwd = self.workspace();
        std::fs::create_dir_all(&cwd).expect("workspace dir");
        let session_id = session_raw.to_string();
        let cwd = cwd.to_string_lossy().into_owned();
        let title = title.to_string();
        self.service
            .owners()
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::sessions::create_session(
                    conn,
                    &qaqh_session::db::sessions::NewSession {
                        session_id,
                        parent_session_id: None,
                        title,
                        title_source: Some("user".to_string()),
                        cwd: Some(cwd),
                        model: None,
                        tool_mode: Some("standard".to_string()),
                        model_selection: None,
                        custom_tools: None,
                        frozen_annotation: None,
                        ephemeral: false,
                        backend_kind: "native".into(),
                        acp_agent_id: None,
                    },
                )
            })
            .expect("create persisted session");
    }

    pub(crate) async fn attach(&self, session_id: &SessionId) -> Events {
        self.client
            .attach_session(session_id, 0)
            .await
            .expect("attach_session")
    }

    pub(crate) async fn send_prompt(&self, session_id: &SessionId, input_id: &str, text: &str) {
        self.client
            .call(ControlRequest::Command(CommandRequest::SendPrompt {
                session_id: session_id.clone(),
                input_id: InputId::new(input_id).expect("input id"),
                text: text.to_string(),
                attachments: Vec::new(),
                images: Vec::new(),
            }))
            .await
            .expect("SendPrompt accepted");
    }

    pub(crate) async fn shutdown(self) {
        let Harness {
            _env,
            dir,
            client,
            stop,
            server,
            ..
        } = self;
        drop(client);
        stop.send_replace(true);
        if let Some(server) = server {
            let _ = server.await;
        }
        let _ = crate::v3_server::endpoint::retire(dir.path());
    }
}

pub(crate) async fn drain_turn(
    events: &mut Events,
    budget: Duration,
) -> Vec<SessionEventFrame> {
    let deadline = tokio::time::Instant::now() + budget;
    let mut frames = Vec::new();
    loop {
        let frame = match tokio::time::timeout_at(deadline, events.next_frame()).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(error)) => panic!("会话事件流中断：{error:?}"),
            Err(_) => panic!("回合未在 {budget:?} 内收口，已收 {} 帧", frames.len()),
        };
        let terminal = matches!(frame.event, SessionEvent::TurnFinished { .. });
        frames.push(frame);
        if terminal {
            return frames;
        }
    }
}

pub(crate) async fn drain_prompt_turn(
    events: &mut Events,
    input_id: &str,
    budget: Duration,
) -> Vec<SessionEventFrame> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let frame = match tokio::time::timeout_at(deadline, events.next_frame()).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(error)) => panic!("会话事件流中断：{error:?}"),
            Err(_) => panic!("回合 {input_id} 未在 {budget:?} 内启动"),
        };
        if matches!(
            &frame.event,
            SessionEvent::TurnStarted {
                input_id: Some(started),
                ..
            } if started.as_str() == input_id
        ) {
            let mut frames = vec![frame];
            let rest = drain_turn(events, budget).await;
            frames.extend(rest);
            return frames;
        }
    }
}

pub(crate) fn concat_answer(frames: &[SessionEventFrame]) -> String {
    let mut text = String::new();
    for frame in frames {
        if let SessionEvent::AnswerDelta { text: piece, .. } = &frame.event {
            text.push_str(piece);
        }
    }
    text
}

pub(crate) fn concat_reasoning(frames: &[SessionEventFrame]) -> String {
    let mut text = String::new();
    for frame in frames {
        if let SessionEvent::ReasoningDelta { text: piece, .. } = &frame.event {
            text.push_str(piece);
        }
    }
    text
}
