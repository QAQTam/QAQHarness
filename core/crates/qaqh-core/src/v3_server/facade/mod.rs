
use std::future::Future;
use std::sync::Arc;

use qaqh_protocol::{ContentHash, SessionId};
use qaqh_protocol::{
    AccountRequest, AccountResponse, CommandRequest, CommandResponse, ConfigRequest,
    ConfigResponse, FsRequest, FsResponse, GitxRequest, GitxResponse, MarketplaceRequest,
    MarketplaceResponse, McpRequest, McpResponse, PairingRequest, PairingResponse, RpcError,
    SessionRequest, SessionResponse, ShellRequest, ShellResponse, SystemRequest, SystemResponse,
    ToolCatalogRequest, ToolCatalogResponse, WorkspaceRequest, WorkspaceResponse,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};

use super::identity::ConnectionIdentity;
use super::state::ServerState;

pub(crate) mod blob;
pub(crate) mod config_account;
pub(crate) mod fs;
pub(crate) mod gitx;
pub(crate) mod marketplace;
pub(crate) mod mcp;
pub(crate) mod session;
pub(crate) mod shell;
pub(crate) mod system;

#[cfg(test)]
pub(crate) mod test_support;

#[derive(Clone)]
pub(crate) struct CallContext {

    pub(crate) identity: Arc<ConnectionIdentity>,

    pub(crate) blob_pushes: mpsc::UnboundedSender<BlobPush>,

    pub(crate) attached_sessions: Arc<std::sync::Mutex<std::collections::BTreeSet<SessionId>>>,
}

#[derive(Debug, Clone)]
pub(crate) struct BlobPush {

    pub(crate) session_id: SessionId,

    pub(crate) hash: ContentHash,

    pub(crate) len: u64,
}

pub(crate) trait SystemFacade {
    fn handle_system(
        &self,
        context: &CallContext,
        request: SystemRequest,
    ) -> impl Future<Output = Result<SystemResponse, RpcError>> + Send;
}

pub(crate) trait SessionFacade {
    fn handle_session(
        &self,
        context: &CallContext,
        request: SessionRequest,
    ) -> impl Future<Output = Result<SessionResponse, RpcError>> + Send;

    fn handle_command(
        &self,
        context: &CallContext,
        request: CommandRequest,
    ) -> impl Future<Output = Result<CommandResponse, RpcError>> + Send;

    fn handle_catalog(
        &self,
        context: &CallContext,
        request: ToolCatalogRequest,
    ) -> impl Future<Output = Result<ToolCatalogResponse, RpcError>> + Send;

    fn handle_workspace(
        &self,
        context: &CallContext,
        request: WorkspaceRequest,
    ) -> impl Future<Output = Result<WorkspaceResponse, RpcError>> + Send;
}

pub(crate) trait ShellFacade {
    fn handle_shell(
        &self,
        context: &CallContext,
        request: ShellRequest,
    ) -> impl Future<Output = Result<ShellResponse, RpcError>> + Send;
}

pub(crate) trait ConfigAccountFacade {
    fn handle_config(
        &self,
        context: &CallContext,
        request: ConfigRequest,
    ) -> impl Future<Output = Result<ConfigResponse, RpcError>> + Send;

    fn handle_account(
        &self,
        context: &CallContext,
        request: AccountRequest,
    ) -> impl Future<Output = Result<AccountResponse, RpcError>> + Send;

    fn handle_pairing(
        &self,
        context: &CallContext,
        request: PairingRequest,
    ) -> impl Future<Output = Result<PairingResponse, RpcError>> + Send;
}

pub(crate) trait MarketplaceFacade {
    fn handle_marketplace(
        &self,
        context: &CallContext,
        request: MarketplaceRequest,
    ) -> impl Future<Output = Result<MarketplaceResponse, RpcError>> + Send;
}

pub(crate) trait McpFacade {
    fn handle_mcp(
        &self,
        context: &CallContext,
        request: McpRequest,
    ) -> impl Future<Output = Result<McpResponse, RpcError>> + Send;
}

pub(crate) trait GitxFacade {
    fn handle_gitx(
        &self,
        context: &CallContext,
        request: GitxRequest,
    ) -> impl Future<Output = Result<GitxResponse, RpcError>> + Send;
}

pub(crate) trait FsFacade {
    fn handle_fs(
        &self,
        context: &CallContext,
        request: FsRequest,
    ) -> impl Future<Output = Result<FsResponse, RpcError>> + Send;
}

pub(crate) trait BlobFacade {
    fn push_blob<W: AsyncWrite + Unpin + Send>(
        &self,
        writer: &mut W,
        hash: ContentHash,
        expected_len: u64,
    ) -> impl Future<Output = Result<u64, RpcError>> + Send;
}

pub(crate) trait StreamFacade {
    fn serve_session_events<S>(
        &self,
        stream: S,
        identity: Arc<ConnectionIdentity>,
        session_id: SessionId,
        since_seq: u64,
        cancel: watch::Receiver<bool>,
    ) -> impl Future<Output = ()> + Send
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn serve_daemon_events<S>(
        &self,
        stream: S,
        identity: Arc<ConnectionIdentity>,
        cancel: watch::Receiver<bool>,
    ) -> impl Future<Output = ()> + Send
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn serve_shell_pty<S>(
        &self,
        stream: S,
        identity: Arc<ConnectionIdentity>,
        shell_id: String,
        from_offset: u64,
        cancel: watch::Receiver<bool>,
    ) -> impl Future<Output = ()> + Send
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn serve_client_blob<S>(
        &self,
        stream: S,
        identity: Arc<ConnectionIdentity>,
        role: qaqh_protocol::BlobTransferRole,
    ) -> impl Future<Output = ()> + Send
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn teardown(
        &self,
        identity: &ConnectionIdentity,
        sessions: &std::collections::BTreeSet<SessionId>,
    );
}

/// 写命令的原子幂等准入结果。
pub(crate) enum ReceiptAdmission {
    /// 首次受理，调用方执行后必须 `persist_receipt`。
    Fresh,
    /// 已有终态回执，直接重放、不再执行。
    Replay(qaqh_protocol::ControlReply),
}

pub(crate) trait V3Backend:
    SystemFacade
    + SessionFacade
    + ShellFacade
    + ConfigAccountFacade
    + MarketplaceFacade
    + McpFacade
    + GitxFacade
    + FsFacade
    + BlobFacade
    + StreamFacade
    + Send
    + Sync
    + 'static
{
    fn request_shutdown(&self) {}

    /// 单次原子准入：同键查旧回执 / 复用或受理新命令（写命令专用）。
    fn admit_receipt(
        &self,
        _device: &super::identity::DeviceKey,
        _command_id: &str,
        _fingerprint: &str,
    ) -> impl std::future::Future<Output = Result<ReceiptAdmission, RpcError>> + Send {
        async { Ok(ReceiptAdmission::Fresh) }
    }

    fn persist_receipt(
        &self,
        _device: &super::identity::DeviceKey,
        _command_id: &str,
        _reply: &qaqh_protocol::ControlReply,
    ) -> impl std::future::Future<Output = Result<(), RpcError>> + Send {
        async { Ok(()) }
    }
}

impl V3Backend for SkeletonBackend {}

pub(crate) struct SkeletonBackend {
    pub(crate) state: Arc<ServerState>,
    pub(crate) system: system::SkeletonSystem,
    pub(crate) session: session::SkeletonSession,
    pub(crate) shell: shell::SkeletonShell,
    pub(crate) config_account: config_account::SkeletonConfigAccount,
    pub(crate) marketplace: marketplace::SkeletonMarketplace,
    pub(crate) mcp: mcp::SkeletonMcp,
    pub(crate) gitx: gitx::SkeletonGitx,
    pub(crate) fs: fs::SkeletonFs,
    pub(crate) blob: blob::SkeletonBlob,
}

impl SkeletonBackend {

    pub(crate) fn new(state: Arc<ServerState>) -> Self {
        Self {
            state: Arc::clone(&state),
            system: system::SkeletonSystem::new(Arc::clone(&state)),
            session: session::SkeletonSession::new(Arc::clone(&state)),
            shell: shell::SkeletonShell::new(Arc::clone(&state)),
            config_account: config_account::SkeletonConfigAccount::new(Arc::clone(&state)),
            marketplace: marketplace::SkeletonMarketplace::new(Arc::clone(&state)),
            mcp: mcp::SkeletonMcp::new(),
            gitx: gitx::SkeletonGitx::new(Arc::clone(&state)),
            fs: fs::SkeletonFs::new(Arc::clone(&state)),
            blob: blob::SkeletonBlob::new(state),
        }
    }
}

impl SystemFacade for SkeletonBackend {
    async fn handle_system(
        &self,
        context: &CallContext,
        request: SystemRequest,
    ) -> Result<SystemResponse, RpcError> {
        self.system.handle(context, request).await
    }
}

impl SessionFacade for SkeletonBackend {
    async fn handle_session(
        &self,
        context: &CallContext,
        request: SessionRequest,
    ) -> Result<SessionResponse, RpcError> {
        self.session.handle_session(context, request).await
    }

    async fn handle_command(
        &self,
        context: &CallContext,
        request: CommandRequest,
    ) -> Result<CommandResponse, RpcError> {
        self.session.handle_command(context, request).await
    }

    async fn handle_catalog(
        &self,
        context: &CallContext,
        request: ToolCatalogRequest,
    ) -> Result<ToolCatalogResponse, RpcError> {
        self.session.handle_catalog(context, request).await
    }

    async fn handle_workspace(
        &self,
        context: &CallContext,
        request: WorkspaceRequest,
    ) -> Result<WorkspaceResponse, RpcError> {
        self.session.handle_workspace(context, request).await
    }
}

impl ShellFacade for SkeletonBackend {
    async fn handle_shell(
        &self,
        context: &CallContext,
        request: ShellRequest,
    ) -> Result<ShellResponse, RpcError> {
        self.shell.handle(context, request).await
    }
}

impl ConfigAccountFacade for SkeletonBackend {
    async fn handle_config(
        &self,
        context: &CallContext,
        request: ConfigRequest,
    ) -> Result<ConfigResponse, RpcError> {
        self.config_account.handle_config(context, request).await
    }

    async fn handle_account(
        &self,
        context: &CallContext,
        request: AccountRequest,
    ) -> Result<AccountResponse, RpcError> {
        self.config_account.handle_account(context, request).await
    }

    async fn handle_pairing(
        &self,
        context: &CallContext,
        request: PairingRequest,
    ) -> Result<PairingResponse, RpcError> {
        self.config_account.handle_pairing(context, request).await
    }
}

impl MarketplaceFacade for SkeletonBackend {
    async fn handle_marketplace(
        &self,
        context: &CallContext,
        request: MarketplaceRequest,
    ) -> Result<MarketplaceResponse, RpcError> {
        self.marketplace.handle(context, request).await
    }
}

impl McpFacade for SkeletonBackend {
    async fn handle_mcp(
        &self,
        context: &CallContext,
        request: McpRequest,
    ) -> Result<McpResponse, RpcError> {
        self.mcp.handle(context, request).await
    }
}

impl GitxFacade for SkeletonBackend {
    async fn handle_gitx(
        &self,
        context: &CallContext,
        request: GitxRequest,
    ) -> Result<GitxResponse, RpcError> {
        self.gitx.handle(context, request).await
    }
}

impl FsFacade for SkeletonBackend {
    async fn handle_fs(
        &self,
        context: &CallContext,
        request: FsRequest,
    ) -> Result<FsResponse, RpcError> {
        self.fs.handle(context, request).await
    }
}

impl BlobFacade for SkeletonBackend {
    async fn push_blob<W: AsyncWrite + Unpin + Send>(
        &self,
        writer: &mut W,
        hash: ContentHash,
        expected_len: u64,
    ) -> Result<u64, RpcError> {
        self.blob.push(writer, hash, expected_len).await
    }
}
