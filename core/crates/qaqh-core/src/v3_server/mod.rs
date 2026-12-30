
mod blob_store;
pub(crate) mod bus;
mod connection;
pub(crate) mod endpoint;
pub(crate) mod error;
pub(crate) mod facade;
pub(crate) mod identity;
mod receipts;
pub(crate) mod resource_probe;
pub(crate) mod session_runtime;
pub(crate) mod shell_table;
pub(crate) mod state;
pub(crate) mod streams;
mod util;

#[cfg(test)]
pub(crate) mod harness;
#[cfg(test)]
mod invariants;
#[cfg(test)]
mod iroh_loopback;

pub(crate) use util::{lock, now_ms};

use std::sync::Arc;

use qaqh_protocol::{ControlRequest, ControlResponse};
use qaqh_transport::MuxTransport;

use facade::{CallContext, SkeletonBackend, V3Backend};
use state::{ServerConfig, ServerState};

pub(crate) struct V3Server<T: MuxTransport, B: V3Backend = SkeletonBackend> {
    transport: T,
    state: Arc<ServerState>,
    backend: B,
}

impl<T: MuxTransport> V3Server<T, SkeletonBackend> {

    #[allow(dead_code)]
    pub(crate) fn new(transport: T, config: ServerConfig, os_user: impl Into<String>) -> Arc<Self> {
        Self::with_state(transport, ServerState::new(config, os_user))
    }

    pub(crate) fn with_state(transport: T, state: Arc<ServerState>) -> Arc<Self> {
        let backend = SkeletonBackend::new(Arc::clone(&state));
        Arc::new(Self {
            transport,
            state,
            backend,
        })
    }
}

impl<T: MuxTransport, B: V3Backend> V3Server<T, B> {
    pub(crate) fn with_backend(transport: T, state: Arc<ServerState>, backend: B) -> Arc<Self> {
        Arc::new(Self {
            transport,
            state,
            backend,
        })
    }

    pub(crate) async fn dispatch(
        &self,
        context: &CallContext,
        request: ControlRequest,
    ) -> ControlResponse {
        let outcome = match request {
            ControlRequest::System(request) => self
                .backend
                .handle_system(context, request)
                .await
                .map(ControlResponse::System),
            ControlRequest::Session(request) => self
                .backend
                .handle_session(context, request)
                .await
                .map(ControlResponse::Session),
            ControlRequest::Command(request) => self
                .backend
                .handle_command(context, request)
                .await
                .map(ControlResponse::Command),
            ControlRequest::Shell(request) => self
                .backend
                .handle_shell(context, request)
                .await
                .map(ControlResponse::Shell),
            ControlRequest::Marketplace(request) => self
                .backend
                .handle_marketplace(context, request)
                .await
                .map(ControlResponse::Marketplace),
            ControlRequest::Config(request) => self
                .backend
                .handle_config(context, request)
                .await
                .map(ControlResponse::Config),
            ControlRequest::Account(request) => self
                .backend
                .handle_account(context, request)
                .await
                .map(ControlResponse::Account),
            ControlRequest::Pairing(request) => self
                .backend
                .handle_pairing(context, request)
                .await
                .map(ControlResponse::Pairing),
            ControlRequest::Gitx(request) => self
                .backend
                .handle_gitx(context, request)
                .await
                .map(ControlResponse::Gitx),
            ControlRequest::Fs(request) => self
                .backend
                .handle_fs(context, request)
                .await
                .map(ControlResponse::Fs),
            ControlRequest::ToolCatalog(request) => self
                .backend
                .handle_catalog(context, request)
                .await
                .map(ControlResponse::ToolCatalog),
            ControlRequest::Mcp(request) => self
                .backend
                .handle_mcp(context, request)
                .await
                .map(ControlResponse::Mcp),
            ControlRequest::Workspace(request) => self
                .backend
                .handle_workspace(context, request)
                .await
                .map(ControlResponse::Workspace),
        };
        match outcome {
            Ok(response) => response,

            Err(error) => ControlResponse::Error(error),
        }
    }
}
