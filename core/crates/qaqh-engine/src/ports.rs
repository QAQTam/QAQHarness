#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use qaqh_protocol::{InputId, InteractionId, ToolCallId, TurnId};
use qaqh_protocol::BlockView;
use qaqh_session::db::DbError;
use qaqh_llm::model::Message;
use tokio::sync::watch;

use crate::turn_engine::{DeclaredToolUse, SettledToolOutcome};
use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_persist::InterruptReason;

pub type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

pub struct ProviderRequest {
    pub turn_id: TurnId,
    pub round: u32,
    pub messages: Vec<Message>,

    pub text_seed: Option<String>,

    pub cancel: watch::Receiver<bool>,

    pub progress: Option<crate::progress::ProgressStream>,
}

#[derive(Default)]
pub struct HooksCell(std::sync::RwLock<Option<std::sync::Arc<crate::session_hooks::SessionHooks>>>);

impl HooksCell {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, hooks: std::sync::Arc<crate::session_hooks::SessionHooks>) {
        *self.0.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(hooks);
    }

    pub fn get(&self) -> Option<std::sync::Arc<crate::session_hooks::SessionHooks>> {
        self.0.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

#[derive(Default)]
pub struct HookDirectives {

    pub denials: HashMap<String, String>,

    pub asks: HashMap<String, String>,

    pub cwd: String,
}

pub struct ToolBatch {
    pub turn_id: TurnId,
    pub round: u32,
    pub uses: Vec<DeclaredToolUse>,
    pub cancel: watch::Receiver<bool>,
    pub hook: HookDirectives,
}

pub struct ToolBatchOutcome {
    pub results: Vec<SettledToolOutcome>,
    pub directive: qaqh_tool_core::v2::TurnDirective,

    pub model_messages: Vec<Message>,

    pub persist_failure: Option<(String, String)>,

    pub suspended: Option<(InteractionId, ToolCallId)>,
}

#[derive(Debug, Clone, Copy)]
pub struct PermissionAnswer {
    pub approved: bool,
    pub trust_folder: bool,
    pub scope: qaqh_protocol::PermissionGrantScope,
}

#[derive(Debug)]
pub enum AskReply {
    Answers(Vec<(String, Vec<String>)>),
    Dismissed,
}

pub trait ProviderPort: Send + Sync {

    fn run_round(&self, request: ProviderRequest) -> BoxFuture<'_, ProviderOutcome>;
}

pub trait ToolExecutor: Send + Sync {

    fn execute_batch(&self, batch: ToolBatch) -> BoxFuture<'_, ToolBatchOutcome>;
}

pub trait SessionSink: Send + Sync {

    fn start_turn(&self, turn_id: &TurnId, input_id: &InputId) -> BoxFuture<'_, Result<(), DbError>>;

    fn append_block(&self, block: BlockView) -> BoxFuture<'_, Result<(), DbError>>;

    fn append_user_turn(
        &self,
        block: BlockView,
        message: Message,
        content_refs: Vec<qaqh_session::db::context_entries::ContentRefLink>,
    ) -> BoxFuture<'_, Result<(), DbError>>;

    fn queue_block(&self, block: BlockView) -> Result<(), DbError>;

    fn snapshot(&self) -> BoxFuture<'_, Result<qaqh_protocol::SessionSnapshot, DbError>>;

    fn load_active_context(
        &self,
    ) -> BoxFuture<'_, Result<qaqh_session::db::context_entries::ActiveContext, DbError>>;

    fn load_blob_texts(
        &self,
        hashes: Vec<String>,
    ) -> BoxFuture<'_, Result<std::collections::HashMap<String, String>, DbError>>;

    fn seal_response(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>>;

    fn seal_partial(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>>;

    fn declare_tool_calls(
        &self,
        turn: &TurnId,
        uses: &[DeclaredToolUse],
    ) -> BoxFuture<'_, Result<(), DbError>>;

    fn inject_failed_tool_results<'a>(
        &'a self,
        turn: &'a TurnId,
        outcome: &'a ProviderOutcome,
        blocks: &'a AttemptBlocks,
        messages: &'a mut Vec<Message>,
    ) -> BoxFuture<'a, Result<(), DbError>>;

    fn finish_turn(
        &self,
        turn_id: &TurnId,
        terminal: qaqh_protocol::TurnTerminal,
        usage: Option<qaqh_protocol::UsageInfo>,
    ) -> BoxFuture<'_, ()>;

    fn interrupt_turn(&self, turn: &TurnId, reason: InterruptReason) -> BoxFuture<'_, ()>;

    fn prompt_blocked(&self, reason: &str);

    fn turn_phase(&self, turn_id: &TurnId, phase: qaqh_protocol::TurnPhase);

    fn retry_notice(&self, attempt: u32, max_attempts: u32, delay_secs: u64, error: &str);

    fn context_usage_observed(&self, turn_id: &TurnId, model: &str, usage: qaqh_protocol::UsageInfo);

    fn emit_activity(&self, state: qaqh_protocol::ActivityState, turn_id: Option<&TurnId>);
}

pub type WorkspaceResolver = std::sync::Arc<dyn Fn(&str) -> Option<std::path::PathBuf> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum LoopError {
    #[error("session loop is closed")]
    Closed,
    #[error(transparent)]
    Db(#[from] qaqh_session::db::DbError),
    #[error("control-plane tool is not implemented: {0}")]
    UnimplementedControlPlane(String),
}

pub struct TurnTerminalNotice {
    pub session_id: String,
    pub turn_id: String,
    pub terminal: qaqh_protocol::TurnTerminal,
    pub error: Option<String>,

    pub trigger: Option<crate::session_input::InterAgentEnvelope>,
}

pub type TurnTerminalPort = Arc<dyn Fn(TurnTerminalNotice) + Send + Sync>;

pub(crate) fn spawn_task<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::runtime::Handle::current().spawn(future)
}

pub(crate) fn read_clone<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}
