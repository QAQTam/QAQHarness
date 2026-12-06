use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use qaqh_protocol::{
    CommandRequest, ControlRequest, ControlResponse, RpcError, SessionEventFrame, SessionId,
    SessionRequest, SessionResponse,
};
use tokio::sync::{broadcast, mpsc};

use crate::runtime::CoreRuntime;
use crate::v3_server::facade::{
    BlobPush, CallContext, ConfigAccountFacade, FsFacade, GitxFacade, MarketplaceFacade,
    McpFacade, SessionFacade, ShellFacade, SystemFacade,
};

pub struct Subscription {
    pub attach_seq: u64,
    pub timeline_epoch: u64,
    pub gap: bool,
    pub replay: Vec<Arc<SessionEventFrame>>,
    pub live: broadcast::Receiver<Arc<SessionEventFrame>>,
}

pub struct LocalClient {
    runtime: Arc<CoreRuntime>,
    context: CallContext,
    _blob_rx: mpsc::UnboundedReceiver<BlobPush>,
}

impl LocalClient {
    pub fn new(runtime: Arc<CoreRuntime>, client_instance_id: &str) -> Self {
        let identity = Arc::new(runtime.state().identity.local_owner(client_instance_id));
        let (blob_pushes, blob_rx) = mpsc::unbounded_channel();
        Self {
            runtime,
            context: CallContext {
                identity,
                blob_pushes,
                attached_sessions: Arc::new(Mutex::new(BTreeSet::new())),
            },
            _blob_rx: blob_rx,
        }
    }

    pub fn client_instance_id(&self) -> &str {
        &self.context.identity.client_instance_id
    }

    pub async fn call(&self, request: ControlRequest) -> Result<ControlResponse, RpcError> {
        let backend = self.runtime.backend();
        match request {
            ControlRequest::System(request) => backend
                .handle_system(&self.context, request)
                .await
                .map(ControlResponse::System),
            ControlRequest::Session(request) => backend
                .handle_session(&self.context, request)
                .await
                .map(ControlResponse::Session),
            ControlRequest::Command(request) => backend
                .handle_command(&self.context, request)
                .await
                .map(ControlResponse::Command),
            ControlRequest::Shell(request) => backend
                .handle_shell(&self.context, request)
                .await
                .map(ControlResponse::Shell),
            ControlRequest::Marketplace(request) => backend
                .handle_marketplace(&self.context, request)
                .await
                .map(ControlResponse::Marketplace),
            ControlRequest::Config(request) => backend
                .handle_config(&self.context, request)
                .await
                .map(ControlResponse::Config),
            ControlRequest::Account(request) => backend
                .handle_account(&self.context, request)
                .await
                .map(ControlResponse::Account),
            ControlRequest::Pairing(request) => backend
                .handle_pairing(&self.context, request)
                .await
                .map(ControlResponse::Pairing),
            ControlRequest::Gitx(request) => backend
                .handle_gitx(&self.context, request)
                .await
                .map(ControlResponse::Gitx),
            ControlRequest::Fs(request) => backend
                .handle_fs(&self.context, request)
                .await
                .map(ControlResponse::Fs),
            ControlRequest::ToolCatalog(request) => backend
                .handle_catalog(&self.context, request)
                .await
                .map(ControlResponse::ToolCatalog),
            ControlRequest::Mcp(request) => backend
                .handle_mcp(&self.context, request)
                .await
                .map(ControlResponse::Mcp),
            ControlRequest::Workspace(request) => backend
                .handle_workspace(&self.context, request)
                .await
                .map(ControlResponse::Workspace),
        }
    }

    pub async fn session_snapshot(
        &self,
        session_id: &SessionId,
        tail_blocks: u32,
        tail_turns: u32,
    ) -> Result<SessionResponse, RpcError> {
        self.runtime
            .backend()
            .handle_session(
                &self.context,
                SessionRequest::GetSessionSnapshot {
                    session_id: session_id.clone(),
                    tail_blocks,
                    tail_turns,
                },
            )
            .await
    }

    pub async fn command(&self, request: CommandRequest) -> Result<ControlResponse, RpcError> {
        self.call(ControlRequest::Command(request)).await
    }

    pub async fn subscribe(
        &self,
        session_id: &SessionId,
        since_seq: u64,
    ) -> Result<Subscription, RpcError> {
        let backend = self.runtime.backend();
        let Some(session) = backend.ensure_session_runtime(session_id).await? else {
            return Err(not_found(session_id));
        };
        if !session.can_access(&self.context.identity.device) {
            return Err(crate::v3_server::error::denied(format!(
                "session `{session_id}` is not visible to this client"
            )));
        }
        let epoch = session.epoch();
        let owner = self.runtime.service().owners().get_or_create(session_id.as_str());
        let attached = owner.attach_after(Some(since_seq));
        let gap = attached.replay.gap || since_seq > attached.attach_seq;
        Ok(Subscription {
            attach_seq: attached.attach_seq,
            timeline_epoch: epoch,
            gap,
            replay: attached.replay.frames,
            live: attached.receiver,
        })
    }

    pub async fn current_seq(&self, session_id: &SessionId) -> Result<u64, RpcError> {
        let _ = self
            .runtime
            .backend()
            .ensure_session_runtime(session_id)
            .await?;
        let owner = self.runtime.service().owners().get_or_create(session_id.as_str());
        Ok(owner.current_seq())
    }
}

fn not_found(session_id: &SessionId) -> RpcError {
    crate::v3_server::error::not_found(format!("session `{session_id}` does not exist"))
}