use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use qaqh_protocol::{
    ControlRequest, ControlResponse, RpcError, SessionEventFrame, SessionId,
};

use crate::runtime::local::LocalClient;
use crate::runtime::probe::AttachedClient;
use crate::runtime::CoreRuntime;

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

pub struct InProcessCoreLink {
    runtime: Arc<CoreRuntime>,
    client: LocalClient,
}

impl InProcessCoreLink {
    pub fn new(runtime: Arc<CoreRuntime>) -> Self {
        let instance = format!("tui-{}", crate::server::random_hex());
        let client = LocalClient::new(Arc::clone(&runtime), &instance);
        Self { runtime, client }
    }

    pub fn client(&self) -> &LocalClient {
        &self.client
    }

    pub fn runtime(&self) -> &Arc<CoreRuntime> {
        &self.runtime
    }
}

impl CoreLink for InProcessCoreLink {
    fn mode(&self) -> LinkMode {
        LinkMode::InProcess
    }

    fn call(&self, request: ControlRequest) -> BoxFuture<'_, Result<ControlResponse, LinkError>> {
        Box::pin(async move { self.client.call(request).await.map_err(LinkError::Rpc) })
    }

    fn subscribe(
        &self,
        session_id: SessionId,
        since_seq: u64,
    ) -> BoxFuture<'_, Result<EventSubscription, LinkError>> {
        Box::pin(async move {
            let subscription = self
                .client
                .subscribe(&session_id, since_seq)
                .await
                .map_err(LinkError::Rpc)?;
            let (tx, live) = tokio::sync::mpsc::channel(1024);
            let mut broadcast = subscription.live;
            tokio::spawn(async move {
                loop {
                    match broadcast.recv().await {
                        Ok(frame) => {
                            if tx.send(frame).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            Ok(EventSubscription {
                attach_seq: subscription.attach_seq,
                timeline_epoch: subscription.timeline_epoch,
                gap: subscription.gap,
                replay: subscription.replay,
                live,
            })
        })
    }

    fn current_seq(&self, session_id: SessionId) -> BoxFuture<'_, Result<u64, LinkError>> {
        Box::pin(async move {
            self.client
                .current_seq(&session_id)
                .await
                .map_err(LinkError::Rpc)
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.runtime.shutdown().await;
        })
    }
}

pub struct IpcCoreLink {
    client: Arc<AttachedClient>,
}

impl IpcCoreLink {
    pub fn new(client: AttachedClient) -> Self {
        Self { client: Arc::new(client) }
    }

    pub fn from_shared(client: Arc<AttachedClient>) -> Self {
        Self { client }
    }
}

impl CoreLink for IpcCoreLink {
    fn mode(&self) -> LinkMode {
        LinkMode::Attached
    }

    fn call(&self, request: ControlRequest) -> BoxFuture<'_, Result<ControlResponse, LinkError>> {
        Box::pin(async move {
            self.client
                .call(request)
                .await
                .map_err(|error| LinkError::Transport(error.to_string()))
        })
    }

    fn subscribe(
        &self,
        session_id: SessionId,
        since_seq: u64,
    ) -> BoxFuture<'_, Result<EventSubscription, LinkError>> {
        Box::pin(async move {
            let events = self
                .client
                .attach_session(&session_id, since_seq)
                .await
                .map_err(|error| LinkError::Transport(error.to_string()))?;
            let attach_seq = events.attach().seq;
            let timeline_epoch = events.attach().timeline_epoch;
            let (tx, live) = tokio::sync::mpsc::channel(1024);
            let mut stream = events;
            tokio::spawn(async move {
                loop {
                    match stream.next_frame().await {
                        Ok(frame) => {
                            if tx.send(Arc::new(frame)).await.is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            log::warn!("[tui] session event stream ended: {error}");
                            break;
                        }
                    }
                }
            });
            Ok(EventSubscription {
                attach_seq,
                timeline_epoch,
                gap: false,
                replay: Vec::new(),
                live,
            })
        })
    }

    fn current_seq(&self, session_id: SessionId) -> BoxFuture<'_, Result<u64, LinkError>> {
        Box::pin(async move {
            let request = ControlRequest::Session(
                qaqh_protocol::SessionRequest::GetSessionSnapshot {
                    session_id,
                    tail_blocks: 1,
                    tail_turns: 1,
                },
            );
            match self.client.call(request).await {
                Ok(ControlResponse::Session(qaqh_protocol::SessionResponse::Snapshot(snapshot))) => {
                    Ok(snapshot.seq)
                }
                Ok(other) => Err(LinkError::Transport(format!(
                    "unexpected snapshot reply: {other:?}"
                ))),
                Err(error) => Err(LinkError::Transport(error.to_string())),
            }
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
