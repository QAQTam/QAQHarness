
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use qaqh_client::v3::V3Client;
use qaqh_protocol::{BlockId, SessionId};
use qaqh_protocol::{
    ClientCredential, ClientHello, ClientKind, ControlRequest, ControlResponse, SessionEvent,
    ShellRequest, ShellResponse,
};
use qaqh_transport::duplex::duplex_pair_with_buffer;
use qaqh_transport::{
    MuxConfig, MuxTransport, YamuxTransport, bind_local_ipc, connect_local_ipc,
};
use tokio::task::JoinHandle;

use super::V3Server;
use super::error::ServerError;
use super::facade::SkeletonBackend;
use super::identity::{DeviceKey, Scope};
use super::iroh_loopback::{IrohTransport, iroh_loopback_pair};
use super::session_runtime::SessionRuntime;
use super::state::{ServerConfig, ServerState};

pub(crate) trait BackendFactory: Copy + Send + Sync + 'static {
    type Transport: MuxTransport;
    fn name() -> &'static str;
    fn pair(self) -> impl Future<Output = (Self::Transport, Self::Transport)> + Send;
}

#[derive(Clone, Copy)]
pub(crate) struct YamuxFactory;

impl BackendFactory for YamuxFactory {
    type Transport = YamuxTransport;
    fn name() -> &'static str {
        "yamux"
    }
    async fn pair(self) -> (Self::Transport, Self::Transport) {
        duplex_pair_with_buffer(MuxConfig::default(), 256 * 1024)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LocalIpcFactory;

impl BackendFactory for LocalIpcFactory {
    type Transport = YamuxTransport;
    fn name() -> &'static str {
        "local_ipc"
    }
    async fn pair(self) -> (Self::Transport, Self::Transport) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        #[cfg(unix)]
        let dir = tempfile::tempdir().expect("local IPC temp dir");
        #[cfg(unix)]
        let path = dir.path().join(format!(
            "guard-{}-{seq}.sock",
            u64::from(std::process::id())
        ));
        #[cfg(windows)]
        let path = std::path::PathBuf::from(format!(
            r"\\.\pipe\qaqh-v3-guard-{}-{seq}",
            std::process::id()
        ));
        let mut listener = bind_local_ipc(&path).await.expect("bind local IPC");
        let client = connect_local_ipc(&path).await.expect("connect local IPC");
        let server = listener.accept().await.expect("accept local IPC");
        (client, server)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct IrohFactory;

impl BackendFactory for IrohFactory {
    type Transport = IrohTransport;
    fn name() -> &'static str {
        "iroh"
    }
    async fn pair(self) -> (Self::Transport, Self::Transport) {
        iroh_loopback_pair().await
    }
}

pub(crate) const OS_USER: &str = "qaqh-v3-guard";

pub(crate) const DEVICE_TOKEN: &str = "guard-phone-token";

pub(crate) fn owner_device() -> DeviceKey {
    format!("os:{OS_USER}")
}

pub(crate) fn paired_device() -> DeviceKey {
    format!(
        "device-digest:{}",
        crate::ringing_state::device_registry::token_digest(DEVICE_TOKEN)
    )
}

pub(crate) fn config() -> ServerConfig {
    ServerConfig {
        build_id: "guard-build".to_string(),
        server_instance_id: "guard-instance".to_string(),
        channel: "dev".to_string(),
        ring_capacity: 2048,
        subscriber_queue: 512,
        inline_budget_bytes: 64 * 1024,
        blob_chunk_bytes: 64 * 1024,
        exec_delta_chunk_bytes: 4 * 1024,
        max_timeline_blocks: 4096,
        shell_history_bytes: 64 * 1024,
        shell_queue_chunks: 256,
    }
}

pub(crate) fn state() -> Arc<ServerState> {
    let state = ServerState::new(config(), OS_USER);
    let digest = crate::ringing_state::device_registry::token_digest(DEVICE_TOKEN);
    state
        .identity
        .register_device_digest(&digest, "guard-phone", "守卫手机", Scope::Device, 0);
    state
}

pub(crate) fn owner_hello(instance: &str) -> ClientHello {
    ClientHello::new(
        instance,
        ClientKind::Desktop,
        ClientCredential::LocalOsUser {
            user: OS_USER.to_string(),
        },
    )
}

pub(crate) fn device_hello(instance: &str) -> ClientHello {
    ClientHello::new(
        instance,
        ClientKind::Mobile,
        ClientCredential::PairedDevice {
            token: DEVICE_TOKEN.to_string(),
        },
    )
}

pub(crate) async fn spawn_server<B: MuxTransport>(
    transport: B,
    state: Arc<ServerState>,
) -> (
    Arc<V3Server<B, SkeletonBackend>>,
    JoinHandle<Result<(), ServerError>>,
) {
    let server = V3Server::with_state(transport, state);
    let handle = tokio::spawn(Arc::clone(&server).serve());
    (server, handle)
}

pub(crate) async fn connect<B: MuxTransport>(transport: B, hello: ClientHello) -> V3Client<B> {
    V3Client::connect(transport, hello)
        .await
        .expect("握手必须成功")
}

pub(crate) fn session_for(state: &Arc<ServerState>, accessor: &DeviceKey) -> Arc<SessionRuntime> {
    let session = state.create_session(&owner_device());
    session.allow_device(accessor);
    session
}

pub(crate) async fn open_shell<B: MuxTransport>(
    client: &V3Client<B>,
    session_id: &SessionId,
) -> String {
    match client
        .call(ControlRequest::Shell(ShellRequest::Open {
            session_id: Some(session_id.clone()),
            cols: 120,
            rows: 40,
            cwd: None,
            shell: None,
        }))
        .await
        .expect("开 shell")
    {
        ControlResponse::Shell(ShellResponse::Opened(view)) => view.shell_id,
        other => panic!("开 shell 回执形状不符：{other:?}"),
    }
}

pub(crate) fn answer(
    session_id: &SessionId,
    block_id: &BlockId,
    text: impl Into<String>,
) -> SessionEvent {
    SessionEvent::AnswerDelta {
        session_id: session_id.clone(),
        block_id: block_id.clone(),
        text: text.into(),
    }
}

pub(crate) fn block(ordinal: u64) -> BlockId {
    BlockId::new(format!("guard-block-{ordinal:04}")).expect("block id")
}

pub(crate) fn percentile_ms(samples: &mut [Duration], fraction: f64) -> f64 {
    if samples.is_empty() {
        return f64::NAN;
    }
    samples.sort_unstable();
    let index = ((samples.len() as f64 - 1.0) * fraction).round() as usize;
    samples[index.min(samples.len() - 1)].as_secs_f64() * 1000.0
}

pub(crate) fn mean_ms(samples: &[Duration]) -> f64 {
    if samples.is_empty() {
        return f64::NAN;
    }
    samples
        .iter()
        .map(|sample| sample.as_secs_f64())
        .sum::<f64>()
        * 1000.0
        / samples.len() as f64
}

pub(crate) fn max_ms(samples: &[Duration]) -> f64 {
    samples
        .iter()
        .map(|sample| sample.as_secs_f64() * 1000.0)
        .fold(0.0f64, f64::max)
}

pub(crate) fn machine_fingerprint() -> String {
    format!(
        "{} cores / {} MiB RAM / profile=debug",
        std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(0),
        probe_total_memory_mib()
    )
}

fn probe_total_memory_mib() -> u64 {
    let Ok(info) = std::fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in info.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(value) = rest.split_whitespace().next()
            && let Ok(kib) = value.parse::<u64>()
        {
            return kib / 1024;
        }
    }
    0
}

/// 测试专用慢后端：把 `SessionRequest::List` 延迟固定时长，其余请求原样转发。
///
/// 用于证明服务端控制面读写半流 + 并发 spawn 的多路复用：慢只读请求不得阻塞后续快速请求。
pub(crate) struct SlowBackend {
    pub(crate) inner: SkeletonBackend,
    pub(crate) list_delay: Duration,
}

impl super::facade::V3Backend for SlowBackend {}

impl super::facade::SystemFacade for SlowBackend {
    fn handle_system(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::SystemRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::SystemResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_system(context, request)
    }
}

impl super::facade::SessionFacade for SlowBackend {
    async fn handle_session(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::SessionRequest,
    ) -> Result<qaqh_protocol::SessionResponse, qaqh_protocol::RpcError> {
        if matches!(request, qaqh_protocol::SessionRequest::List { .. }) {
            tokio::time::sleep(self.list_delay).await;
        }
        super::facade::SessionFacade::handle_session(&self.inner, context, request).await
    }

    fn handle_command(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::CommandRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::CommandResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_command(context, request)
    }

    fn handle_catalog(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::ToolCatalogRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::ToolCatalogResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_catalog(context, request)
    }

    fn handle_workspace(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::WorkspaceRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::WorkspaceResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_workspace(context, request)
    }
}

impl super::facade::ShellFacade for SlowBackend {
    fn handle_shell(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::ShellRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::ShellResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_shell(context, request)
    }
}

impl super::facade::ConfigAccountFacade for SlowBackend {
    fn handle_config(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::ConfigRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::ConfigResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_config(context, request)
    }

    fn handle_account(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::AccountRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::AccountResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_account(context, request)
    }

    fn handle_pairing(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::PairingRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::PairingResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_pairing(context, request)
    }
}

impl super::facade::MarketplaceFacade for SlowBackend {
    fn handle_marketplace(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::MarketplaceRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::MarketplaceResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_marketplace(context, request)
    }
}

impl super::facade::McpFacade for SlowBackend {
    fn handle_mcp(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::McpRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::McpResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_mcp(context, request)
    }
}

impl super::facade::GitxFacade for SlowBackend {
    fn handle_gitx(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::GitxRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::GitxResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_gitx(context, request)
    }
}

impl super::facade::FsFacade for SlowBackend {
    fn handle_fs(
        &self,
        context: &super::facade::CallContext,
        request: qaqh_protocol::FsRequest,
    ) -> impl std::future::Future<Output = Result<qaqh_protocol::FsResponse, qaqh_protocol::RpcError>> + Send {
        self.inner.handle_fs(context, request)
    }
}

impl super::facade::BlobFacade for SlowBackend {
    fn push_blob<W: tokio::io::AsyncWrite + Unpin + Send>(
        &self,
        writer: &mut W,
        hash: qaqh_protocol::ContentHash,
        expected_len: u64,
    ) -> impl std::future::Future<Output = Result<u64, qaqh_protocol::RpcError>> + Send {
        super::facade::BlobFacade::push_blob(&self.inner, writer, hash, expected_len)
    }
}

impl super::facade::StreamFacade for SlowBackend {
    fn serve_session_events<S>(
        &self,
        stream: S,
        identity: Arc<super::identity::ConnectionIdentity>,
        session_id: SessionId,
        since_seq: u64,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = ()> + Send
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        super::facade::StreamFacade::serve_session_events(
            &self.inner, stream, identity, session_id, since_seq, cancel,
        )
    }

    fn serve_daemon_events<S>(
        &self,
        stream: S,
        identity: Arc<super::identity::ConnectionIdentity>,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = ()> + Send
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        super::facade::StreamFacade::serve_daemon_events(&self.inner, stream, identity, cancel)
    }

    fn serve_shell_pty<S>(
        &self,
        stream: S,
        identity: Arc<super::identity::ConnectionIdentity>,
        shell_id: String,
        from_offset: u64,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = ()> + Send
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        super::facade::StreamFacade::serve_shell_pty(
            &self.inner, stream, identity, shell_id, from_offset, cancel,
        )
    }

    fn serve_client_blob<S>(
        &self,
        stream: S,
        identity: Arc<super::identity::ConnectionIdentity>,
        role: qaqh_protocol::BlobTransferRole,
    ) -> impl std::future::Future<Output = ()> + Send
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        super::facade::StreamFacade::serve_client_blob(&self.inner, stream, identity, role)
    }

    fn teardown(
        &self,
        identity: &super::identity::ConnectionIdentity,
        sessions: &std::collections::BTreeSet<SessionId>,
    ) {
        super::facade::StreamFacade::teardown(&self.inner, identity, sessions)
    }
}
