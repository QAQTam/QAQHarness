use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_protocol::{
    BlockId, CommandInteractionResolution, CommandRequest, CommandResponse, ContentRef,
    ControlRequest, InputId, ModelSelection, SessionEvent, SessionEventFrame, SessionId,
    SessionRequest, SessionResponse, SessionSnapshot, SessionSummary, TurnId, TurnTerminal,
    UsageInfo,
};
use tokio::sync::broadcast;

use crate::runtime::local::LocalClient;
use crate::runtime::{BootOptions, CoreRuntime};

#[derive(Debug)]
pub enum SdkError {
    Config(String),
    Transport(String),
    Protocol(String),
    Rpc(String),
    Exited(String),
}

impl std::fmt::Display for SdkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(detail) => write!(formatter, "config error: {detail}"),
            Self::Transport(detail) => write!(formatter, "transport error: {detail}"),
            Self::Protocol(detail) => write!(formatter, "protocol error: {detail}"),
            Self::Rpc(detail) => write!(formatter, "rpc error: {detail}"),
            Self::Exited(detail) => write!(formatter, "turn ended without a terminal: {detail}"),
        }
    }
}

impl std::error::Error for SdkError {}

#[derive(Debug, Clone)]
pub struct NewSession {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<ModelSelection>,
}

impl Default for NewSession {
    fn default() -> Self {
        Self {
            title: None,
            cwd: None,
            model: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TurnOutcome {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub terminal: TurnTerminal,
    pub usage: UsageInfo,
    pub answer: String,
    pub interactions_rejected: u32,
}

pub struct TurnStream {
    session_id: SessionId,
    live: broadcast::Receiver<Arc<SessionEventFrame>>,
    finished: bool,
}

impl TurnStream {
    pub async fn next(&mut self) -> Result<Option<Arc<SessionEventFrame>>, SdkError> {
        if self.finished {
            return Ok(None);
        }
        loop {
            match self.live.recv().await {
                Err(broadcast::error::RecvError::Closed) => return Ok(None),
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    return Err(SdkError::Transport(format!(
                        "event stream lagged by {skipped} frames"
                    )));
                }
                Ok(frame) => {
                    if frame.event.session_id() != &self.session_id {
                        continue;
                    }
                    if matches!(frame.event, SessionEvent::TurnFinished { .. }) {
                        self.finished = true;
                    }
                    return Ok(Some(frame));
                }
            }
        }
    }
}

pub struct QaqhCore {
    runtime: Arc<CoreRuntime>,
    client: LocalClient,
}

impl QaqhCore {
    pub async fn open(data_dir: impl AsRef<Path>) -> Result<Self, SdkError> {
        let root = data_dir.as_ref();
        let options = BootOptions {
            data_root: Some(root.to_path_buf()),
            ..BootOptions::embedded()
        };
        let runtime = CoreRuntime::boot(options)
            .await
            .map_err(SdkError::Config)?;
        let instance = format!("sdk-{}", crate::server::random_hex());
        let client = LocalClient::new(Arc::clone(&runtime), &instance);
        Ok(Self { runtime, client })
    }

    pub fn service(&self) -> &qaqh_engine::QaqhService {
        self.runtime.service()
    }

    pub fn data_root(&self) -> &Path {
        self.runtime.data_root()
    }

    pub async fn create_session(&self, request: NewSession) -> Result<SessionSummary, SdkError> {
        match self
            .client
            .call(ControlRequest::Session(SessionRequest::Create {
                title: request.title,
                cwd: request.cwd,
                tool_mode: None,
                model_selection: request.model,
                custom_tools: None,
                handoff_from: None,
                backend: None,
            }))
            .await
            .map_err(rpc)?
        {
            qaqh_protocol::ControlResponse::Session(SessionResponse::Created(summary)) => {
                Ok(summary)
            }
            other => Err(SdkError::Protocol(format!(
                "unexpected create reply: {other:?}"
            ))),
        }
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SdkError> {
        match self
            .client
            .call(ControlRequest::Session(SessionRequest::List {
                include_archived: false,
            }))
            .await
            .map_err(rpc)?
        {
            qaqh_protocol::ControlResponse::Session(SessionResponse::Sessions(list)) => Ok(list),
            other => Err(SdkError::Protocol(format!(
                "unexpected session list reply: {other:?}"
            ))),
        }
    }

    pub async fn snapshot(&self, session_id: &SessionId) -> Result<SessionSnapshot, SdkError> {
        match self
            .client
            .session_snapshot(session_id, 200, 40)
            .await
            .map_err(rpc)?
        {
            SessionResponse::Snapshot(snapshot) => Ok(*snapshot),
            other => Err(SdkError::Protocol(format!(
                "unexpected snapshot reply: {other:?}"
            ))),
        }
    }

    pub async fn send_prompt(
        &self,
        session_id: &SessionId,
        prompt: &str,
    ) -> Result<TurnStream, SdkError> {
        let since = self
            .client
            .current_seq(session_id)
            .await
            .map_err(rpc)?;
        let subscription = self
            .client
            .subscribe(session_id, since)
            .await
            .map_err(rpc)?;
        if subscription.gap {
            return Err(SdkError::Protocol(
                "event cursor fell out of the replay window".to_string(),
            ));
        }
        let input_id = InputId::new(format!("IN-{}", crate::server::random_hex()))
            .map_err(|error| SdkError::Protocol(error.to_string()))?;
        match self
            .client
            .command(CommandRequest::SendPrompt {
                session_id: session_id.clone(),
                input_id,
                text: prompt.to_string(),
                attachments: Vec::new(),
                images: Vec::new(),
            })
            .await
            .map_err(rpc)?
        {
            qaqh_protocol::ControlResponse::Command(CommandResponse::Accepted { .. }) => {}
            other => {
                return Err(SdkError::Protocol(format!(
                    "unexpected prompt reply: {other:?}"
                )));
            }
        }
        Ok(TurnStream {
            session_id: session_id.clone(),
            live: subscription.live,
            finished: false,
        })
    }

    pub async fn run_turn(
        &self,
        session_id: &SessionId,
        prompt: &str,
    ) -> Result<TurnOutcome, SdkError> {
        let mut stream = self.send_prompt(session_id, prompt).await?;
        let mut answers: BTreeMap<BlockId, String> = BTreeMap::new();
        let mut rejected = 0u32;
        let mut terminal: Option<(TurnId, TurnTerminal, UsageInfo)> = None;
        while let Some(frame) = stream.next().await? {
            match &frame.event {
                SessionEvent::AnswerDelta { block_id, text, .. } => {
                    answers.entry(block_id.clone()).or_default().push_str(text);
                }
                SessionEvent::BlockFinal {
                    block_id, content, ..
                } => {
                    answers.insert(block_id.clone(), inline_text(content));
                }
                SessionEvent::InteractionRequested { interaction, .. } => {
                    self.reject_interaction(session_id, interaction.interaction_id.clone())
                        .await?;
                    rejected += 1;
                }
                SessionEvent::PromptBlocked { reason, .. } => {
                    return Err(SdkError::Exited(format!("prompt blocked: {reason}")));
                }
                SessionEvent::TurnFinished {
                    turn_id,
                    terminal: finished,
                    usage,
                    ..
                } => {
                    terminal = Some((turn_id.clone(), finished.clone(), usage.clone()));
                    break;
                }
                _ => {}
            }
        }
        let Some((turn_id, terminal, usage)) = terminal else {
            return Err(SdkError::Exited(
                "event stream closed before TurnFinished".to_string(),
            ));
        };
        Ok(TurnOutcome {
            session_id: session_id.clone(),
            turn_id,
            terminal,
            usage,
            answer: answers.into_values().collect::<Vec<_>>().join("\n\n"),
            interactions_rejected: rejected,
        })
    }

    pub async fn cancel_turn(&self, session_id: &SessionId) -> Result<(), SdkError> {
        match self
            .client
            .command(CommandRequest::CancelTurn {
                session_id: session_id.clone(),
            })
            .await
            .map_err(rpc)?
        {
            qaqh_protocol::ControlResponse::Command(CommandResponse::CancelAccepted) => Ok(()),
            other => Err(SdkError::Protocol(format!(
                "unexpected cancel reply: {other:?}"
            ))),
        }
    }

    pub async fn shutdown(self) -> Result<(), SdkError> {
        self.runtime.shutdown().await;
        self.runtime.retire_endpoint();
        Ok(())
    }

    async fn reject_interaction(
        &self,
        session_id: &SessionId,
        interaction_id: qaqh_protocol::InteractionId,
    ) -> Result<(), SdkError> {
        self.client
            .command(CommandRequest::RespondInteraction {
                session_id: session_id.clone(),
                interaction_id,
                resolution: CommandInteractionResolution::Reject {
                    text: "non-interactive client cannot approve this request".to_string(),
                },
            })
            .await
            .map_err(rpc)?;
        Ok(())
    }
}

pub fn inline_text(content: &ContentRef) -> String {
    match content {
        ContentRef::Inline { text } => text.clone(),
        ContentRef::Windowed { preview, .. } => preview.clone(),
        ContentRef::Blob { .. } => String::new(),
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn rpc(error: qaqh_protocol::RpcError) -> SdkError {
    SdkError::Rpc(format!("{:?}: {}", error.code, error.message))
}