
mod blob;
mod config_account;
mod fs;
#[cfg(feature = "desktop")]
mod gitx;
#[cfg(feature = "desktop")]
mod gitx_sync;
#[cfg(not(feature = "desktop"))]
mod gitx {
    use qaqh_protocol::{GitxRequest, GitxResponse, RpcError};
    use super::{bad_request, CallContext, RealBackend};

    pub(super) async fn handle(
        _backend: &RealBackend,
        _context: &CallContext,
        _request: GitxRequest,
    ) -> Result<GitxResponse, RpcError> {
        Err(bad_request("gitx is disabled on this platform"))
    }
}
mod marketplace;
#[cfg(feature = "desktop")]
mod mcp;
#[cfg(not(feature = "desktop"))]
mod mcp {
    use qaqh_protocol::{McpRequest, McpResponse, RpcError};
    use super::{bad_request, CallContext, RealBackend};

    pub(super) async fn handle(
        _backend: &RealBackend,
        _context: &CallContext,
        _request: McpRequest,
    ) -> Result<McpResponse, RpcError> {
        Err(bad_request("mcp is disabled on this platform"))
    }
}
mod receipts;
mod session;
mod shell;
mod streams;
mod system;
mod workspace;
#[cfg(feature = "desktop")]
mod workspace_clone;

#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use qaqh_protocol::{ContentHash, ContentRef, JsonText, SessionId};
use crate::ringing_state::{DeviceRegistry, PendingCommandStore, pairing::PairingTable};
use qaqh_session::RingingHub;
use qaqh_protocol::{
    AccountRequest, AccountResponse, ConfigRequest, ConfigResponse, ErrorCode, FsRequest,
    FsResponse, GitxRequest, GitxResponse, MarketplaceRequest, MarketplaceResponse, McpRequest,
    McpResponse, PairingRequest,
    PairingResponse, RpcError, SessionRequest, SessionResponse, ShellRequest, ShellResponse,
    SystemRequest, SystemResponse, ToolCatalogRequest, ToolCatalogResponse, WorkspaceRequest,
    WorkspaceResponse,
};
use qaqh_engine::QaqhService;
use tokio::io::AsyncWrite;
use tokio::sync::watch;

use crate::v3_server::facade::{
    BlobFacade, BlobPush, CallContext, ConfigAccountFacade, FsFacade, GitxFacade,
    MarketplaceFacade, McpFacade, SessionFacade, ShellFacade, SystemFacade, V3Backend,
};
use crate::v3_server::identity::Scope;
use crate::v3_server::session_runtime::SessionRuntime;
use crate::v3_server::state::ServerState;

type ShellSession = (String, Option<SessionId>);

#[derive(Clone)]
pub(crate) struct RealBackend {
    pub(crate) service: QaqhService,
    pub(crate) state: Arc<ServerState>,
    pub(crate) hub: Arc<RingingHub>,
    pub(crate) pairings: Arc<Mutex<PairingTable>>,
    pub(crate) devices: Arc<DeviceRegistry>,
    pub(crate) shutdown: watch::Sender<bool>,
    pub(crate) receipts: Arc<Mutex<PendingCommandStore>>,
    shell_sessions: Arc<Mutex<HashMap<String, ShellSession>>>,
    #[cfg(feature = "desktop")]
    pub(crate) acp_clients: Arc<crate::acp_client::AcpClientManager>,
    #[cfg(feature = "desktop")]
    pub(crate) workspace_clones: Arc<workspace_clone::CloneRegistry>,
}

impl RealBackend {
    pub(crate) async fn new(
        service: QaqhService,
        state: Arc<ServerState>,
        hub: Arc<RingingHub>,
        pairings: Arc<Mutex<PairingTable>>,
        devices: Arc<DeviceRegistry>,
        shutdown: watch::Sender<bool>,
        receipts: Arc<Mutex<PendingCommandStore>>,
    ) -> Result<Self, String> {
        #[cfg(feature = "desktop")]
        let acp_clients = {
            let acp = Arc::new(crate::acp_client::AcpClientManager::new());
            let owners = Arc::clone(&service.owners());
            acp.set_owner_lookup(Arc::new(move |session_id| Some(owners.get_or_create(session_id))));
            let owners = Arc::clone(&service.owners());
            acp.set_event_sink(Arc::new(move |event| {
                if let Some(owner) = owners.peek(event.session_id().as_str()) {
                    owner.publish_now(event);
                }
            }));
            acp
        };
        let backend = Self {
            service,
            state,
            hub,
            pairings,
            devices,
            shutdown,
            receipts,
            shell_sessions: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(feature = "desktop")]
            acp_clients,
            #[cfg(feature = "desktop")]
            workspace_clones: Arc::new(workspace_clone::CloneRegistry::default()),
        };
        {
            let sink_state = Arc::clone(&backend.state);
            let sink_service = backend.service.clone();
            backend.service.owners().set_event_sink(Arc::new(move |event| {
                use qaqh_protocol::{DaemonEvent, SessionEvent};
                let daemon = match event {
                    SessionEvent::SessionMetaChanged { session_id, .. } => {
                        match session::summary_sync(&sink_service, session_id) {
                            Ok(summary) => DaemonEvent::SessionUpserted {
                                session: Box::new(summary),
                            },
                            Err(error) => {
                                log::error!(
                                    "v3_daemon_events: SessionMetaChanged summary failed: {}",
                                    error.message
                                );
                                return;
                            }
                        }
                    }
                    SessionEvent::ActivityChanged {
                        session_id,
                        activity,
                        ..
                    } => DaemonEvent::SessionActivityChanged {
                        session_id: session_id.clone(),
                        activity: *activity,
                    },
                    SessionEvent::SessionRemoved { session_id } => DaemonEvent::SessionRemoved {
                        session_id: session_id.clone(),
                    },
                    _ => return,
                };
                sink_state.publish_daemon_event(daemon);
            }));
        }
        backend.sync_devices().await?;
        Ok(backend)
    }

    /// 广播守护进程全局事件（`StreamKind::DaemonEvents` 唯一发布口）。
    pub(crate) fn publish_daemon_event(&self, event: qaqh_protocol::DaemonEvent) {
        self.state.publish_daemon_event(event);
    }

    async fn sync_devices(&self) -> Result<(), String> {
        let records = self.devices.list().await?;
        for record in records {
            let scope = match record.scope {
                crate::ringing_state::Scope::View => Scope::Device,
                crate::ringing_state::Scope::Interact => Scope::Device,
                crate::ringing_state::Scope::Admin => Scope::Owner,
            };
            self.state.identity.register_device_digest(
                &record.token_digest,
                &record.device_id,
                &record.name,
                scope,
                record.created_at_ms,
            );
        }
        Ok(())
    }

    pub(crate) async fn ensure_session_runtime(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<Arc<SessionRuntime>>, RpcError> {
        if let Some(session) = self.state.session(session_id) {
            return Ok(Some(session));
        }
        let raw = session_id.as_str().to_string();
        let row = self
            .service
            .owners()
            .db()
            .read(move |conn| qaqh_session::db::sessions::session_row(conn, &raw))
            .await
            .map_err(|error| internal(format!("lookup persisted session `{session_id}`: {error}")))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let owner = format!("os:{}", self.state.identity.os_user());
        let runtime = self.state.register_session(session_id.clone(), &owner);
        if !row.title.is_empty() {
            runtime.rename(row.title);
        }
        Ok(Some(runtime))
    }

    pub(crate) async fn session_for(
        &self,
        context: &CallContext,
        session_id: &SessionId,
    ) -> Result<Arc<SessionRuntime>, RpcError> {
        let session = self
            .ensure_session_runtime(session_id)
            .await?
            .ok_or_else(|| {
                crate::v3_server::error::not_found(format!("没有会话 `{session_id}`"))
            })?;
        if !session.can_access(&context.identity.device) {
            return Err(crate::v3_server::error::denied(format!(
                "设备无权访问会话 `{session_id}`"
            )));
        }
        Ok(session)
    }

    pub(crate) fn shell_session(&self, shell_id: &str) -> Option<ShellSession> {
        self.shell_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(shell_id)
            .cloned()
    }

    pub(crate) fn set_shell_session(
        &self,
        owner: String,
        shell_id: String,
        session_id: Option<SessionId>,
    ) {
        self.shell_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(shell_id, (owner, session_id));
    }

    pub(crate) fn remove_shell_session(&self, shell_id: &str) {
        self.shell_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(shell_id);
    }

    pub(crate) async fn put_blob(
        &self,
        session_id: &SessionId,
        bytes: Vec<u8>,
    ) -> Result<ContentRef, RpcError> {
        let session_id = session_id.as_str().to_string();
        let len = bytes.len() as u64;
        let hash = self
            .hub
            .put_content_async(&session_id, "application/octet-stream", bytes, false)
            .await
            .map_err(|error| internal(format!("store blob: {error}")))?;
        let hash = ContentHash::from_hex(&hash)
            .map_err(|error| internal(format!("invalid stored content hash: {error}")))?;
        let _ = self.state.push_bus.send(BlobPush {
            session_id: SessionId::new(session_id).expect("validated session id"),
            hash,
            len,
        });
        Ok(ContentRef::Blob { hash, len })
    }

    pub(crate) async fn content_ref_for_text(
        &self,
        session_id: &SessionId,
        text: String,
    ) -> Result<ContentRef, RpcError> {
        if text.len() > self.state.config.inline_budget_bytes {
            self.put_blob(session_id, text.into_bytes()).await
        } else {
            Ok(ContentRef::Inline { text })
        }
    }

    pub(crate) async fn push_blob<W: AsyncWrite + Unpin + Send>(
        &self,
        writer: &mut W,
        hash: ContentHash,
        expected_len: u64,
    ) -> Result<u64, RpcError> {
        blob::push(self, writer, hash, expected_len).await
    }
}

impl SystemFacade for RealBackend {
    async fn handle_system(
        &self,
        context: &CallContext,
        request: SystemRequest,
    ) -> Result<SystemResponse, RpcError> {
        system::handle(self, context, request).await
    }
}

impl SessionFacade for RealBackend {
    async fn handle_session(
        &self,
        context: &CallContext,
        request: SessionRequest,
    ) -> Result<SessionResponse, RpcError> {
        session::handle_session(self, context, request).await
    }

    async fn handle_command(
        &self,
        context: &CallContext,
        request: qaqh_protocol::CommandRequest,
    ) -> Result<qaqh_protocol::CommandResponse, RpcError> {
        session::handle_command(self, context, request).await
    }

    async fn handle_catalog(
        &self,
        context: &CallContext,
        request: ToolCatalogRequest,
    ) -> Result<ToolCatalogResponse, RpcError> {
        session::handle_catalog(self, context, request).await
    }

    async fn handle_workspace(
        &self,
        context: &CallContext,
        request: WorkspaceRequest,
    ) -> Result<WorkspaceResponse, RpcError> {
        workspace::handle(self, context, request).await
    }
}

impl ShellFacade for RealBackend {
    async fn handle_shell(
        &self,
        context: &CallContext,
        request: ShellRequest,
    ) -> Result<ShellResponse, RpcError> {
        shell::handle(self, context, request).await
    }
}

impl ConfigAccountFacade for RealBackend {
    async fn handle_config(
        &self,
        context: &CallContext,
        request: ConfigRequest,
    ) -> Result<ConfigResponse, RpcError> {
        config_account::handle_config(self, context, request).await
    }

    async fn handle_account(
        &self,
        context: &CallContext,
        request: AccountRequest,
    ) -> Result<AccountResponse, RpcError> {
        config_account::handle_account(self, context, request).await
    }

    async fn handle_pairing(
        &self,
        context: &CallContext,
        request: PairingRequest,
    ) -> Result<PairingResponse, RpcError> {
        config_account::handle_pairing(self, context, request).await
    }
}

impl McpFacade for RealBackend {
    async fn handle_mcp(
        &self,
        context: &CallContext,
        request: McpRequest,
    ) -> Result<McpResponse, RpcError> {
        mcp::handle(self, context, request).await
    }
}

impl MarketplaceFacade for RealBackend {
    async fn handle_marketplace(
        &self,
        context: &CallContext,
        request: MarketplaceRequest,
    ) -> Result<MarketplaceResponse, RpcError> {
        marketplace::handle(self, context, request).await
    }
}

impl GitxFacade for RealBackend {
    async fn handle_gitx(
        &self,
        context: &CallContext,
        request: GitxRequest,
    ) -> Result<GitxResponse, RpcError> {
        gitx::handle(self, context, request).await
    }
}

impl FsFacade for RealBackend {
    async fn handle_fs(
        &self,
        context: &CallContext,
        request: FsRequest,
    ) -> Result<FsResponse, RpcError> {
        fs::handle(self, context, request).await
    }
}

impl BlobFacade for RealBackend {
    async fn push_blob<W: AsyncWrite + Unpin + Send>(
        &self,
        writer: &mut W,
        hash: ContentHash,
        expected_len: u64,
    ) -> Result<u64, RpcError> {
        self.push_blob(writer, hash, expected_len).await
    }
}

impl V3Backend for RealBackend {
    fn request_shutdown(&self) {
        #[cfg(feature = "desktop")]
        {
            let acp_clients = Arc::clone(&self.acp_clients);
            tokio::spawn(async move { acp_clients.shutdown().await });
        }
        self.shutdown.send_replace(true);
    }

    async fn admit_receipt(
        &self,
        device: &crate::v3_server::identity::DeviceKey,
        command_id: &str,
        fingerprint: &str,
    ) -> Result<crate::v3_server::facade::ReceiptAdmission, RpcError> {
        receipts::admit(self, device, command_id, fingerprint).await
    }

    async fn persist_receipt(
        &self,
        device: &crate::v3_server::identity::DeviceKey,
        command_id: &str,
        reply: &qaqh_protocol::ControlReply,
    ) -> Result<(), RpcError> {
        receipts::persist(self, device, command_id, reply).await
    }
}

pub(crate) fn local_ipc_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let _ = data_dir;
        std::path::PathBuf::from(format!(r"\\.\pipe\qaqh-core-{}", std::process::id()))
    }
    #[cfg(not(windows))]
    {
        data_dir.join("daemon.sock")
    }
}

pub(crate) fn internal(message: impl Into<String>) -> RpcError {
    RpcError {
        code: ErrorCode::Internal,
        message: message.into(),
        retryable: false,
    }
}

pub(crate) fn bad_request(message: impl Into<String>) -> RpcError {
    RpcError {
        code: ErrorCode::BadRequest,
        message: message.into(),
        retryable: false,
    }
}

pub(crate) fn json_text(value: &serde_json::Value) -> Result<JsonText, RpcError> {
    serde_json::to_string(value)
        .map(JsonText::new)
        .map_err(|error| internal(format!("serialize backend JSON: {error}")))
}
