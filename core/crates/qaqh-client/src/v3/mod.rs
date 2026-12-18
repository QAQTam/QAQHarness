
mod blob;
mod daemon_events;
mod endpoint;
mod session_events;
mod shell_output;

pub use blob::{AssembledBlob, BlobInbox};
pub use daemon_events::DaemonEventsStream;
pub use endpoint::{EndpointError, resolve_daemon_endpoint};
pub use qaqh_transport::FrameIoError;

pub use qaqh_transport::YamuxTransport;
pub use session_events::{SessionEventsStream, SessionStreamStats};
pub use shell_output::{ShellOutputStream, ShellStreamStats};

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use qaqh_protocol::{ContentHash, SessionId};
use qaqh_protocol::{
    BlobChunkFrame, BlobTransferRole, ClientCredential, ClientHello, ClientKind, ControlCall,
    ControlReply, ControlRequest, ControlResponse, DeliveryClass, EndpointReject, ErrorCode,
    FrameMeta, RpcError, ServerHello, StreamAttach, StreamKind, verify_handshake,
};
use qaqh_transport::{
    MuxError, MuxTransport, connect_local_ipc, read_frame, write_frame,
};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {

    #[error("传输层失败：{0}")]
    Transport(#[from] MuxError),

    #[error("帧 I/O 失败：{0}")]
    Frame(#[from] FrameIoError),

    #[error("服务端拒绝：{code:?} {message}")]
    Rpc {

        code: ErrorCode,

        message: String,

        retryable: bool,
    },

    #[error("握手被拒：{0:?}")]
    HandshakeRejected(qaqh_protocol::HandshakeRejectReason),

    #[error("服务端在 attach 前关闭了流（未认证/越权/会话不存在）")]
    StreamRejected,

    #[error("daemon 端点校验失败：{0}")]
    Endpoint(#[from] EndpointError),

    #[error("启动 qaqh core 失败：{0}")]
    DaemonLaunch(String),

    #[error("qaqh core 未在期限内发布可连接端点")]
    DaemonStartTimeout,

    #[error("qaqh core 未在期限内完成 V3 握手")]
    HandshakeTimeout,

    #[error("协议错误：{0}")]
    Protocol(String),
}

impl ClientError {

    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Rpc { code, .. } => Some(*code),
            _ => None,
        }
    }

    fn from_reply(error: RpcError) -> Self {
        Self::Rpc {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        }
    }
}

/// 控制面链路失败（可克隆，用于统一唤醒所有在飞调用）。
#[derive(Debug, Clone)]
enum LinkFailure {

    Eof,

    Protocol(String),
}

impl LinkFailure {
    fn from_frame_io(error: FrameIoError) -> Self {
        match error {
            FrameIoError::Eof => Self::Eof,
            other => Self::Protocol(format!("控制面流 I/O 失败：{other}")),
        }
    }

    fn into_client_error(self) -> ClientError {
        match self {
            Self::Eof => ClientError::Transport(MuxError::Closed),
            Self::Protocol(detail) => ClientError::Transport(MuxError::Protocol { detail }),
        }
    }
}

type PendingCall = oneshot::Sender<Result<ControlReply, ClientError>>;

enum ControlState {

    Open(HashMap<String, PendingCall>),

    Closed(LinkFailure),
}

fn close_locked(state: &mut ControlState, reason: LinkFailure) -> Vec<PendingCall> {
    match std::mem::replace(state, ControlState::Closed(reason)) {
        ControlState::Open(pending) => pending.into_values().collect(),
        ControlState::Closed(_) => Vec::new(),
    }
}

/// 全双工控制面多路复用：`command_id → oneshot` 派发，慢 RPC 绝不堵后续调用。
struct ControlMux {
    state: std::sync::Mutex<ControlState>,
    calls: mpsc::UnboundedSender<ControlCall>,
}

impl ControlMux {
    fn register(&self, command_id: &str, tx: PendingCall) -> Result<(), ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match &mut *state {
            ControlState::Open(pending) => {
                pending.insert(command_id.to_string(), tx);
                Ok(())
            }
            ControlState::Closed(reason) => Err(reason.clone().into_client_error()),
        }
    }

    /// 按 `command_id` 派发回执；未登记的回执属于协议越界，立刻收摊（Fail-Closed）。
    fn complete(&self, reply: ControlReply) -> Result<(), LinkFailure> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match &mut *state {
            ControlState::Open(pending) => {
                if let Some(tx) = pending.remove(&reply.command_id) {
                    let _ = tx.send(Ok(reply));
                    return Ok(());
                }
            }
            ControlState::Closed(reason) => return Err(reason.clone()),
        }
        let reason = LinkFailure::Protocol(format!(
            "收到未登记 command_id 的 ControlReply：{}",
            reply.command_id
        ));
        let waiters = close_locked(&mut state, reason.clone());
        drop(state);
        deliver_failure(waiters, reason.clone());
        Err(reason)
    }

    fn fail(&self, reason: LinkFailure) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let waiters = close_locked(&mut state, reason.clone());
        drop(state);
        deliver_failure(waiters, reason);
    }
}

fn deliver_failure(waiters: Vec<PendingCall>, reason: LinkFailure) {
    for tx in waiters {
        let _ = tx.send(Err(reason.clone().into_client_error()));
    }
}

pub struct V3Client<B: MuxTransport> {
    transport: B,
    control: Arc<ControlMux>,
    client_nonce: String,
    next_command_id: AtomicU64,
    hello: ClientHello,
    accepted: ServerHello,
    /// 收件箱取走后留下 `None`；用锁包住使 `V3Client` 成为 `Sync`（可跨任务共享 `Arc`）。
    blobs: std::sync::Mutex<Option<BlobInbox>>,
    accept_task: JoinHandle<()>,
    control_writer: JoinHandle<()>,
    control_reader: JoinHandle<()>,
    cancel: watch::Sender<bool>,
}

impl<B: MuxTransport> V3Client<B> {

    pub async fn connect(transport: B, hello: ClientHello) -> Result<Self, ClientError> {

        match verify_handshake(&hello, "", "") {
            ServerHello::Rejected(reject) => {
                return Err(ClientError::HandshakeRejected(reject.reason));
            }
            ServerHello::Accepted { .. } => {}
        }
        let mut stream = transport.open_bi().await?;
        write_frame(&mut stream, &StreamKind::Control).await?;
        write_frame(&mut stream, &hello).await?;
        let accepted: ServerHello = match read_frame(&mut stream).await {
            Ok(server_hello) => server_hello,

            Err(FrameIoError::Eof) => return Err(ClientError::StreamRejected),
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if let ServerHello::Rejected(reject) = accepted {
            return Err(ClientError::HandshakeRejected(reject.reason));
        }

        let (mut reader, mut writer) = tokio::io::split(stream);
        let (call_tx, mut call_rx) = mpsc::unbounded_channel::<ControlCall>();
        let control = Arc::new(ControlMux {
            state: std::sync::Mutex::new(ControlState::Open(HashMap::new())),
            calls: call_tx,
        });

        let writer_mux = Arc::clone(&control);
        let control_writer = tokio::spawn(async move {
            let mut scratch = qaqh_transport::framing::FrameBuffer::new();
            while let Some(call) = call_rx.recv().await {
                if let Err(error) =
                    qaqh_transport::framing::write_frame_buffered(&mut writer, &call, &mut scratch)
                        .await
                {
                    writer_mux.fail(LinkFailure::from_frame_io(error));
                    return;
                }
            }
        });

        let reader_mux = Arc::clone(&control);
        let control_reader = tokio::spawn(async move {
            let mut scratch = qaqh_transport::framing::FrameBuffer::new();
            loop {
                match qaqh_transport::framing::read_frame_buffered::<_, ControlReply>(
                    &mut reader,
                    &mut scratch,
                )
                .await
                {
                    Ok(reply) => {
                        if let Err(reason) = reader_mux.complete(reply) {
                            log::debug!("v3_client: 控制面多路复用收摊：{reason:?}");
                            return;
                        }
                    }
                    Err(error) => {
                        reader_mux.fail(LinkFailure::from_frame_io(error));
                        return;
                    }
                }
            }
        });

        let (cancel, cancel_rx) = watch::channel(false);
        let (blob_tx, blob_inbox) = BlobInbox::channel();
        let accept_transport = transport.clone();
        let accept_task = tokio::spawn(async move {
            blob::accept_pushes(accept_transport, blob_tx, cancel_rx).await;
        });

        Ok(Self {
            transport,
            control,
            client_nonce: uuid::Uuid::new_v4().to_string(),
            next_command_id: AtomicU64::new(0),
            hello,
            accepted,
            blobs: std::sync::Mutex::new(Some(blob_inbox)),
            accept_task,
            control_writer,
            control_reader,
            cancel,
        })
    }

    pub fn server_hello(&self) -> &ServerHello {
        &self.accepted
    }

    pub fn hello(&self) -> &ClientHello {
        &self.hello
    }

    pub fn transport(&self) -> &B {
        &self.transport
    }

    pub async fn call(&self, request: ControlRequest) -> Result<ControlResponse, ClientError> {
        let id = self.next_command_id.fetch_add(1, Ordering::SeqCst) + 1;
        let command_id = format!("{}-cmd-{id}", self.client_nonce);
        self.call_idempotent(&command_id, request).await
    }

    pub async fn call_idempotent(
        &self,
        command_id: &str,
        request: ControlRequest,
    ) -> Result<ControlResponse, ClientError> {
        let call = ControlCall {
            command_id: command_id.to_string(),
            request,
        };
        let (tx, rx) = oneshot::channel();
        self.control.register(command_id, tx)?;
        if self.control.calls.send(call).is_err() {
            let reason = LinkFailure::Protocol("控制面写任务已终止".to_string());
            self.control.fail(reason.clone());
            return Err(reason.into_client_error());
        }
        let reply = match rx.await {
            Ok(result) => result?,
            Err(_) => {
                return Err(ClientError::Protocol(
                    "控制面回执通道被丢弃，连接已失效".to_string(),
                ));
            }
        };
        match reply.response {
            ControlResponse::Error(error) => Err(ClientError::from_reply(error)),
            response => Ok(response),
        }
    }

    pub async fn attach_session(
        &self,
        session_id: &SessionId,
        since_seq: u64,
    ) -> Result<SessionEventsStream<B::BiStream>, ClientError> {
        let mut stream = self.transport.open_bi().await?;
        let kind = StreamKind::SessionEvents {
            session_id: session_id.clone(),
            since_seq,
        };
        write_frame(&mut stream, &kind).await?;
        let attach: StreamAttach = match read_frame(&mut stream).await {
            Ok(attach) => attach,
            Err(FrameIoError::Eof) => return Err(ClientError::StreamRejected),
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if attach.stream != kind {
            return Err(ClientError::Protocol(format!(
                "attach 回执的流身份不符：请求 {kind:?}，回执 {:?}",
                attach.stream
            )));
        }
        Ok(SessionEventsStream::new(stream, attach))
    }

    /// 订阅守护进程全局事件流（名册/工作区/配置/MCP 的实时变更，替代轮询）。
    pub async fn attach_daemon_events(&self) -> Result<DaemonEventsStream<B::BiStream>, ClientError> {
        let mut stream = self.transport.open_bi().await?;
        let kind = StreamKind::DaemonEvents;
        write_frame(&mut stream, &kind).await?;
        let attach: StreamAttach = match read_frame(&mut stream).await {
            Ok(attach) => attach,
            Err(FrameIoError::Eof) => return Err(ClientError::StreamRejected),
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if attach.stream != kind {
            return Err(ClientError::Protocol(format!(
                "daemon events attach 回执的流身份不符：期望 {kind:?}，收到 {:?}",
                attach.stream
            )));
        }
        Ok(DaemonEventsStream::new(stream, attach))
    }

    pub async fn attach_shell(
        &self,
        shell_id: &str,
        from_offset: u64,
    ) -> Result<ShellOutputStream<B::BiStream>, ClientError> {
        let mut stream = self.transport.open_bi().await?;
        let kind = StreamKind::ShellPty {
            shell_id: shell_id.to_string(),
            from_offset,
        };
        write_frame(&mut stream, &kind).await?;
        let attach: StreamAttach = match read_frame(&mut stream).await {
            Ok(attach) => attach,
            Err(FrameIoError::Eof) => return Err(ClientError::StreamRejected),
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if attach.stream != kind {
            return Err(ClientError::Protocol(format!(
                "shell attach 回执的流身份不符：请求 {kind:?}，回执 {:?}",
                attach.stream
            )));
        }
        Ok(ShellOutputStream::new(stream, attach, from_offset))
    }

    pub async fn upload_blob(
        &self,
        session_id: &SessionId,
        bytes: &[u8],
    ) -> Result<ContentHash, ClientError> {
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let hash = ContentHash::from_bytes(digest);
        let len = bytes.len() as u64;
        let mut stream = self.transport.open_bi().await?;
        let kind = StreamKind::BlobTransfer {
            role: BlobTransferRole::ClientUpload {
                session_id: session_id.clone(),
                hash,
                len,
            },
        };
        write_frame(&mut stream, &kind).await?;
        const CHUNK_BYTES: usize = 64 * 1024;
        if bytes.is_empty() {
            let frame = BlobChunkFrame {
                meta: FrameMeta {
                    seq: 1,
                    server_ts_ms: 0,
                    delivery: DeliveryClass::Reliable,
                },
                hash,
                offset: 0,
                bytes: bytes::Bytes::new(),
                last: true,
            };
            write_frame(&mut stream, &frame).await?;
        } else {
            let mut offset = 0usize;
            let mut seq = 0u64;
            while offset < bytes.len() {
                let end = (offset + CHUNK_BYTES).min(bytes.len());
                seq += 1;
                let frame = BlobChunkFrame {
                    meta: FrameMeta {
                        seq,
                        server_ts_ms: 0,
                        delivery: DeliveryClass::Reliable,
                    },
                    hash,
                    offset: offset as u64,
                    bytes: bytes::Bytes::copy_from_slice(&bytes[offset..end]),
                    last: end == bytes.len(),
                };
                write_frame(&mut stream, &frame).await?;
                offset = end;
            }
        }
        let ack: bool = match read_frame(&mut stream).await {
            Ok(ok) => ok,
            Err(FrameIoError::Eof) => return Err(ClientError::StreamRejected),
            Err(error) => return Err(ClientError::Frame(error)),
        };
        if !ack {
            return Err(ClientError::Protocol("服务端拒绝了 blob 上传".to_string()));
        }
        Ok(hash)
    }

    pub async fn fetch_blob(&self, hash: &ContentHash) -> Result<bytes::Bytes, ClientError> {
        let mut stream = self.transport.open_bi().await?;
        let kind = StreamKind::BlobTransfer {
            role: BlobTransferRole::ClientFetch { hash: *hash },
        };
        write_frame(&mut stream, &kind).await?;
        blob::receive_fetched_blob(&mut stream, *hash).await
    }

    pub fn take_blob_inbox(&self) -> Option<BlobInbox> {
        self.blobs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }

    /// 控制面链路是否已断开（读写任一半失败即置位；前端据此触发重连）。
    pub fn is_disconnected(&self) -> bool {
        matches!(
            &*self
                .control
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            ControlState::Closed(_)
        )
    }
}

impl V3Client<YamuxTransport> {
    const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(15);

    pub async fn connect_local(
        data_root: &Path,
        expected_build_id: Option<&str>,
        expected_channel: &str,
        client_instance_id: &str,
        launch_if_missing: bool,
    ) -> Result<Self, ClientError> {
        if client_instance_id.trim().is_empty() {
            return Err(ClientError::Protocol(
                "client_instance_id must be non-empty".to_string(),
            ));
        }
        let hello = ClientHello::new(
            client_instance_id,
            ClientKind::Desktop,
            ClientCredential::LocalOsUser {
                user: local_os_user()?,
            },
        );
        let deadline = tokio::time::Instant::now() + Self::DAEMON_START_TIMEOUT;
        let mut launched = false;

        loop {
            match resolve_daemon_endpoint(data_root, expected_channel, expected_build_id) {
                Ok(endpoint) => {
                    let path = endpoint.local_ipc.as_deref().ok_or_else(|| {
                        ClientError::Protocol("daemon.endpoint 未声明本地 IPC 端点".to_string())
                    })?;
                    match connect_local_ipc(Path::new(path)).await {
                        Ok(transport) => {
                            return match tokio::time::timeout_at(
                                deadline,
                                Self::connect(transport, hello.clone()),
                            )
                            .await
                            {
                                Ok(result) => result,
                                Err(_) => Err(ClientError::HandshakeTimeout),
                            };
                        }
                        Err(error) => {
                            if !launch_if_missing {
                                return Err(error.into());
                            }
                            if !launched {
                                launch_daemon(data_root)?;
                                launched = true;
                            }
                        }
                    }
                }
                Err(error) => {

                    match endpoint_recovery(
                        &error,
                        launch_if_missing,
                        crate::discovery::daemon_lock_held(data_root),
                    ) {
                        None => return Err(error.into()),
                        Some(EndpointRecovery::FailClosed) => {
                            return Err(ClientError::Protocol(format!(
                                "`daemon.endpoint` 与本端不匹配,且确有 daemon 正在运行\
                                 ({error});请重启旧 daemon,或以匹配构建重连"
                            )));
                        }
                        Some(EndpointRecovery::Heal) => {
                            if !launched {

                                let _ = std::fs::remove_file(data_root.join(
                                    qaqh_protocol::DAEMON_ENDPOINT_FILE,
                                ));
                                #[cfg(not(windows))]
                                let _ = std::fs::remove_file(data_root.join("daemon.sock"));
                                launch_daemon(data_root)?;
                                launched = true;
                            }
                        }
                        Some(EndpointRecovery::Launch) => {
                            if !launched {
                                launch_daemon(data_root)?;
                                launched = true;
                            }
                        }
                    }
                }
            }

            if tokio::time::Instant::now() >= deadline {
                return Err(ClientError::DaemonStartTimeout);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn local_os_user() -> Result<String, ClientError> {
    let variable = if cfg!(windows) { "USERNAME" } else { "USER" };
    std::env::var(variable)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            ClientError::Protocol(format!("本地 OS 用户标识缺失：环境变量 {variable} 为空"))
        })
}

fn launch_daemon(data_root: &Path) -> Result<(), ClientError> {
    let executable = crate::discovery::daemon_executable()
        .map_err(|error| ClientError::DaemonLaunch(error.to_string()))?;
    crate::discovery::spawn_daemon_process(&executable, data_root)
        .map_err(|error| ClientError::DaemonLaunch(error.to_string()))
}

enum EndpointRecovery {

    Launch,

    Heal,

    FailClosed,
}

fn endpoint_recovery(
    error: &EndpointError,
    launch_if_missing: bool,
    lock_held: bool,
) -> Option<EndpointRecovery> {
    if !launch_if_missing {
        return None;
    }
    match error {
        EndpointError::Rejected(EndpointReject::Unreadable(_)) => Some(EndpointRecovery::Launch),

        EndpointError::Rejected(_) | EndpointError::BuildIdMismatch { .. } => {
            if lock_held {
                Some(EndpointRecovery::FailClosed)
            } else {
                Some(EndpointRecovery::Heal)
            }
        }
    }
}

impl From<qaqh_protocol::FrameError> for ClientError {
    fn from(error: qaqh_protocol::FrameError) -> Self {
        ClientError::Frame(FrameIoError::Frame(error))
    }
}

impl From<std::io::Error> for ClientError {
    fn from(error: std::io::Error) -> Self {
        ClientError::Frame(FrameIoError::Io(error))
    }
}

impl<B: MuxTransport> Drop for V3Client<B> {
    fn drop(&mut self) {
        self.cancel.send_replace(true);
        self.accept_task.abort();
        self.control_writer.abort();
        self.control_reader.abort();
        self.control.fail(LinkFailure::Protocol("控制面客户端已释放".to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{
        DAEMON_ENDPOINT_FILE, DaemonEndpoint, EndpointChannel, PROTOCOL_FINGERPRINT, PROTOCOL_REV,
        write_daemon_endpoint,
    };
    use qaqh_protocol::SystemRequest;
    use qaqh_transport::{MuxConfig, bind_local_ipc, duplex::duplex_pair};
    use std::path::PathBuf;
    use std::time::Instant;

    /// 宪法 #12 红→绿反证：旧实现控制面是全局 `Mutex<stream>` 串行一问一答，第二发调用
    /// 会被第一发慢回执堵死（HOL）；全双工多路复用后必须按 `command_id` 并发派发。
    #[tokio::test]
    async fn control_mux_serves_concurrent_calls_without_head_of_line_blocking() {
        let (client_transport, server_transport) = duplex_pair(MuxConfig::default());
        let server = tokio::spawn(async move {
            let mut stream = server_transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut stream).await.expect("stream kind");
            assert!(matches!(kind, StreamKind::Control));
            let _hello: ClientHello = read_frame(&mut stream).await.expect("hello");
            write_frame(
                &mut stream,
                &ServerHello::Accepted {
                    server_instance_id: "mux-server".into(),
                    build_id: "mux-build".into(),
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");
            let first: ControlCall = read_frame(&mut stream).await.expect("first call");
            let second: ControlCall = read_frame(&mut stream).await.expect("second call");
            let reply = |call: &ControlCall| ControlReply {
                command_id: call.command_id.clone(),
                response: ControlResponse::System(qaqh_protocol::SystemResponse::Health {
                    uptime_ms: 1,
                    peers: 0,
                }),
            };
            // 刻意先回第二发，再延迟 300ms 回第一发：服务端乱序也须按 command_id 精确派发。
            write_frame(&mut stream, &reply(&second)).await.expect("second reply");
            tokio::time::sleep(Duration::from_millis(300)).await;
            write_frame(&mut stream, &reply(&first)).await.expect("first reply");
            // 优雅收流：确保回执字节先于流关闭出队（与真实服务端同款时序）。
            tokio::io::AsyncWriteExt::shutdown(&mut stream)
                .await
                .expect("shutdown control stream");
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        let hello = ClientHello::new(
            "mux-client",
            ClientKind::Desktop,
            ClientCredential::LocalOsUser { user: "u".into() },
        );
        let client = V3Client::connect(client_transport, hello).await.expect("connect");
        let slow = client.call(ControlRequest::System(SystemRequest::Health));
        let fast = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let started = Instant::now();
            let response = client
                .call(ControlRequest::System(SystemRequest::Health))
                .await
                .expect("fast call");
            (started.elapsed(), response)
        };
        let (slow_result, (fast_elapsed, fast_result)) = tokio::join!(slow, fast);
        assert!(
            matches!(&slow_result, Ok(ControlResponse::System(_))),
            "slow_result = {slow_result:?}"
        );
        assert!(
            matches!(&fast_result, ControlResponse::System(_)),
            "fast_result = {fast_result:?}"
        );
        assert!(
            fast_elapsed < Duration::from_millis(200),
            "第二发控制面调用被第一发慢回执堵死（HOL）：{fast_elapsed:?}"
        );
        server.await.expect("fake server");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "qaqh-v3-connect-local-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    fn local_ipc_path(_dir: &Path, _tag: &str) -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(format!(
                r"\\.\pipe\qaqh-v3-client-{_tag}-{}",
                std::process::id()
            ))
        }
        #[cfg(not(windows))]
        {
            _dir.join("daemon.sock")
        }
    }

    fn endpoint(dir: &Path, build_id: &str, socket: &Path) {
        let endpoint = DaemonEndpoint {
            build_id: build_id.to_string(),
            channel: EndpointChannel("dev".to_string()),
            local_ipc: Some(socket.to_string_lossy().into_owned()),
            iroh: None,
            protocol_rev: PROTOCOL_REV,
            protocol_fingerprint: PROTOCOL_FINGERPRINT,
            written_at_ms: 1,
        };
        write_daemon_endpoint(dir, &endpoint).expect("publish endpoint");
    }

    #[tokio::test]
    async fn connect_local_discovers_endpoint_and_completes_handshake() {
        let dir = temp_dir("handshake");
        let socket = local_ipc_path(&dir, "handshake");
        endpoint(&dir, "build-1", &socket);
        let mut listener = bind_local_ipc(&socket).await.expect("bind");
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();

        let server = tokio::spawn(async move {
            let transport = listener.accept().await.expect("accept");
            let mut stream = transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut stream).await.expect("stream kind");
            assert!(matches!(kind, StreamKind::Control));
            let hello: ClientHello = read_frame(&mut stream).await.expect("client hello");
            assert_eq!(hello.client_instance_id, "client-1");
            assert!(matches!(
                hello.credential,
                ClientCredential::LocalOsUser { .. }
            ));
            write_frame(
                &mut stream,
                &ServerHello::Accepted {
                    server_instance_id: "server-1".to_string(),
                    build_id: "build-1".to_string(),
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");
            let _ = release_rx.await;
        });

        let client_result =
            V3Client::connect_local(&dir, Some("build-1"), "dev", "client-1", false).await;
        let _ = release_tx.send(());
        server.await.expect("server task");
        let client = client_result.expect("connect_local");
        match client.server_hello() {
            ServerHello::Accepted {
                server_instance_id, ..
            } => assert_eq!(server_instance_id, "server-1"),
            other => panic!("必须接受握手，实际 {other:?}"),
        }
    }

    #[tokio::test]
    async fn connect_local_accepts_any_build_id_when_expected_is_none() {
        let dir = temp_dir("any-build");
        let socket = local_ipc_path(&dir, "any-build");
        endpoint(&dir, "4.7.100", &socket);
        let mut listener = bind_local_ipc(&socket).await.expect("bind");
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();

        let server = tokio::spawn(async move {
            let transport = listener.accept().await.expect("accept");
            let mut stream = transport.accept_bi().await.expect("control stream");
            let kind: StreamKind = read_frame(&mut stream).await.expect("stream kind");
            assert!(matches!(kind, StreamKind::Control));
            let _: ClientHello = read_frame(&mut stream).await.expect("client hello");
            write_frame(
                &mut stream,
                &ServerHello::Accepted {
                    server_instance_id: "server-any".to_string(),
                    build_id: "4.7.100".to_string(),
                    protocol_rev: PROTOCOL_REV,
                },
            )
            .await
            .expect("server hello");
            let _ = release_rx.await;
        });

        let client_result = V3Client::connect_local(&dir, None, "dev", "client-1", false).await;
        let _ = release_tx.send(());
        server.await.expect("server task");
        let client = client_result.expect("connect_local without build_id pin");
        match client.server_hello() {
            ServerHello::Accepted { build_id, .. } => assert_eq!(build_id, "4.7.100"),
            other => panic!("必须接受握手，实际 {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn connect_local_times_out_when_server_never_completes_handshake() {
        let dir = temp_dir("handshake-timeout");
        let socket = local_ipc_path(&dir, "handshake-timeout");
        endpoint(&dir, "build-1", &socket);
        let mut listener = bind_local_ipc(&socket).await.expect("bind");
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let _transport = listener.accept().await.expect("accept");
            let _ = release_rx.await;
        });

        let result =
            V3Client::connect_local(&dir, Some("build-1"), "dev", "client-1", false).await;
        let _ = release_tx.send(());
        server.await.expect("server task");
        assert!(matches!(result, Err(ClientError::HandshakeTimeout)));
    }

    #[tokio::test]
    async fn connect_local_without_launch_rejects_missing_endpoint() {
        let dir = temp_dir("missing");
        let error =
            match V3Client::connect_local(&dir, Some("build-1"), "dev", "client-1", false).await {
                Ok(_) => panic!("missing endpoint must fail"),
                Err(error) => error,
            };
        assert!(matches!(error, ClientError::Endpoint(_)));
    }

    #[tokio::test]
    async fn connect_local_refuses_another_build_before_connecting() {
        let dir = temp_dir("wrong-build");
        endpoint(&dir, "old-build", &dir.join("daemon.sock"));
        let error =
            match V3Client::connect_local(&dir, Some("new-build"), "dev", "client-1", false).await
            {
                Ok(_) => panic!("wrong build must fail"),
                Err(error) => error,
            };
        assert!(matches!(
            error,
            ClientError::Endpoint(EndpointError::BuildIdMismatch { .. })
        ));
        assert!(dir.join(DAEMON_ENDPOINT_FILE).exists());
    }

    #[tokio::test]
    async fn stale_endpoint_with_vacant_lock_is_healed_and_launch_is_attempted() {
        if std::env::var("QAQH_BACKEND_ROOT").is_ok() {

            return;
        }
        let dir = temp_dir("heal-stale");
        let socket = local_ipc_path(&dir, "heal-stale");
        endpoint(&dir, "old-build", &socket);

        std::fs::write(dir.join("daemon.lock"), "31337\n").expect("写残留锁");

        let error =
            match V3Client::connect_local(&dir, Some("new-build"), "dev", "client-1", true).await {
                Ok(_) => panic!("测试环境无 daemon,不应握手成功"),
                Err(error) => error,
            };
        assert!(
            matches!(error, ClientError::DaemonLaunch(_)),
            "自愈应走到拉起(测试环境无 daemon → DaemonLaunch),实际 {error:?}"
        );
        assert!(
            !dir.join(DAEMON_ENDPOINT_FILE).exists(),
            "陈旧端点必须被自愈清理"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stale_endpoint_with_a_live_lock_holder_fails_closed() {
        let dir = temp_dir("fail-closed");
        let socket = local_ipc_path(&dir, "fail-closed");
        endpoint(&dir, "old-build", &socket);
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("daemon.lock"))
            .expect("开锁");
        lock.try_lock().expect("测试进程持有锁(扮演活 daemon)");

        let error =
            match V3Client::connect_local(&dir, Some("new-build"), "dev", "client-1", true).await {
                Ok(_) => panic!("活 daemon 持锁时必须 Fail-Closed"),
                Err(error) => error,
            };
        match &error {
            ClientError::Protocol(message) => {
                assert!(message.contains("正在运行"), "须提示重启旧进程:{message}");
            }
            other => panic!("应为 Protocol 提示,实际 {other:?}"),
        }
        assert!(
            dir.join(DAEMON_ENDPOINT_FILE).exists(),
            "Fail-Closed 不得清理端点文件"
        );
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn endpoint_recovery_decision_table() {
        let missing = EndpointError::Rejected(EndpointReject::Unreadable(
            "daemon.endpoint".to_string(),
        ));
        let mismatch = EndpointError::BuildIdMismatch {
            found: "old".into(),
            expected: "new".into(),
        };
        assert!(matches!(
            endpoint_recovery(&missing, true, false),
            Some(EndpointRecovery::Launch)
        ));
        assert!(matches!(
            endpoint_recovery(&mismatch, true, false),
            Some(EndpointRecovery::Heal)
        ));
        assert!(matches!(
            endpoint_recovery(&mismatch, true, true),
            Some(EndpointRecovery::FailClosed)
        ));
        assert!(endpoint_recovery(&missing, false, false).is_none());
        assert!(endpoint_recovery(&mismatch, false, false).is_none());
    }
}
