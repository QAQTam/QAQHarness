
use std::collections::HashMap;
use std::sync::Arc;

use agent_client_protocol::v1::schema::{
    SessionId, SessionNotification,
    SessionUpdate, ToolCall as AcpToolCall, ToolCallUpdate,
};
use agent_client_protocol::{Error, Result};
use base64::Engine as _;
use qaqh_client::v3::{ClientError, SessionEventsStream, V3Client, YamuxTransport};
use qaqh_protocol::SessionId as CoreSessionId;
use qaqh_protocol::{
    ControlRequest, ControlResponse, SessionRequest, SessionResponse,
};
use tokio::io::AsyncRead;
use tokio::sync::{Mutex, watch};

type Client = V3Client<YamuxTransport>;

const OUTPUT_TAIL_LIMIT: usize = 8 * 1024;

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

    tools: Mutex<HashMap<String, ToolStream>>,
}

#[derive(Default)]
struct ToolStream {

    args: String,
    output: String,
    streamed: usize,

    progress_title: String,

    established: bool,

    title_finalized: bool,
}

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

fn client_instance_id() -> String {
    format!(
        "qaqh-acp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    )
}

fn daemon_channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

fn core_model_selection(
    selection: qaqh_config_schema::profile::ModelSelection,
) -> qaqh_protocol::ModelSelection {
    qaqh_protocol::ModelSelection {
        provider_id: selection.provider_id,
        model_id: selection.model_id,
        options: qaqh_protocol::ModelSelectionOptions {
            max_output_tokens: selection.options.max_output_tokens,
            reasoning_effort: selection.options.reasoning_effort,
            native_web_search: selection.options.native_web_search,
            provider_routing: selection.options.provider_routing.map(|r| {
                qaqh_protocol::OpenRouterProviderRouting {
                    only: r.only,
                    allow_fallbacks: r.allow_fallbacks,
                    order: r.order,
                    ignore: r.ignore,
                    require_parameters: r.require_parameters,
                }
            }),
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


pub(super) fn backend_error(error: impl std::fmt::Display) -> Error {
    Error::internal_error().data(error.to_string())
}

pub use agent::run_stdio;

mod agent;
mod permission;
mod render;
mod session;

#[cfg(test)]
mod tests;
