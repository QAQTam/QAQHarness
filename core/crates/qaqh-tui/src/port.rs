use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use qaqh_protocol::{
    ControlRequest, ControlResponse, RpcError, SessionEventFrame, SessionId,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    InProcess,
    Attached,
}

impl LinkMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::InProcess => "in-process",
            Self::Attached => "attached",
        }
    }
}

#[derive(Debug)]
pub enum LinkError {
    Transport(String),
    Rpc(RpcError),
    Unavailable(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(detail) => write!(formatter, "{detail}"),
            Self::Rpc(error) => write!(formatter, "{:?}: {}", error.code, error.message),
            Self::Unavailable(detail) => write!(formatter, "{detail}"),
        }
    }
}

impl std::error::Error for LinkError {}

pub struct EventSubscription {
    pub attach_seq: u64,
    pub timeline_epoch: u64,
    pub gap: bool,
    pub replay: Vec<Arc<SessionEventFrame>>,
    pub live: tokio::sync::mpsc::Receiver<Arc<SessionEventFrame>>,
}

pub trait CoreLink: Send + Sync + 'static {
    fn mode(&self) -> LinkMode;

    fn call(&self, request: ControlRequest) -> BoxFuture<'_, Result<ControlResponse, LinkError>>;

    fn subscribe(
        &self,
        session_id: SessionId,
        since_seq: u64,
    ) -> BoxFuture<'_, Result<EventSubscription, LinkError>>;

    fn current_seq(&self, session_id: SessionId) -> BoxFuture<'_, Result<u64, LinkError>>;

    fn shutdown(&self) -> BoxFuture<'_, ()>;
}