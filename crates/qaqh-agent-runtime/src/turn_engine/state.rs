use tokio::sync::watch;


use std::collections::VecDeque;

use qaqh_core_vocab::{InputId, InteractionId, ToolCallId, TurnId, UsageInfo};
use qaqh_ringing_v3::{InputPurpose, SubagentTerminalView};

use crate::session_input::InterAgentEnvelope;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoopPhase {

    #[default]
    Idle,
    RequestingProvider { round: u32 },
    Streaming { round: u32, block_id: qaqh_core_vocab::BlockId },
    ExecutingToolBatch { round: u32 },
    AwaitingInteraction {
        interaction_id: qaqh_core_vocab::InteractionId,
        call_id: qaqh_core_vocab::ToolCallId,
    },
    FoldingForHandoff { round: u32 },
    Closed,
}

#[derive(Debug, Clone)]
pub struct ActiveTurnState {
    pub turn_id: TurnId,
    pub input_id: InputId,

    pub pending_input: QueuedTurnInput,

    pub round: u32,

    pub retry_budget: u32,

    pub cancel_requested: bool,

    pub folded_this_turn: bool,

    pub finishing: bool,

    pub accrued_usage: Option<UsageInfo>,

    pub context: Option<qaqh_types::ContextUsage>,

    pub turn_config: TurnConfig,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnConfig {

    pub context_window: u32,

    pub auto_compact_threshold: f64,

    pub max_turn_retries: u32,
}

#[derive(Debug, Clone)]
pub struct QueuedTurnInput {
    pub text: String,

    pub message_id: Option<String>,
    pub as_system: bool,
    pub purpose: InputPurpose,

    pub widget_context: Option<serde_json::Value>,

    pub images: Vec<crate::session_input::InputImage>,

    pub attachments: Vec<qaqh_core_vocab::ContentRef>,

    pub inter_agent: Option<InterAgentEnvelope>,

    pub subagent_terminal: Option<SubagentTerminalView>,

    pub turn_config: TurnConfig,
}

#[derive(Debug, Clone, Default)]
pub struct LoopState {
    pub phase: LoopPhase,
    pub active_turn: Option<ActiveTurnState>,
    pub queued_inputs: VecDeque<QueuedTurnInput>,
    pub last_context: Option<UsageInfo>,
    pub handed_off_turn: Option<TurnId>,
    pub slimmed_turn: Option<TurnId>,
}

impl LoopState {

    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.phase, LoopPhase::Closed)
    }

    pub fn reset_history_marks(&mut self) {
        self.handed_off_turn = None;
        self.slimmed_turn = None;
        self.last_context = None;
    }

    pub fn seal_closed(&mut self) {
        self.phase = LoopPhase::Closed;
        self.queued_inputs.clear();
    }

    pub fn abandon(&mut self) {
        self.phase = LoopPhase::Closed;
        self.queued_inputs.clear();
        if let Some(active) = self.active_turn.as_mut() {
            active.cancel_requested = true;
        }
    }

    pub fn clear_active(&mut self, turn_id: &TurnId) {
        if self
            .active_turn
            .as_ref()
            .is_some_and(|active| &active.turn_id == turn_id)
        {
            self.active_turn = None;
            if !self.is_closed() {
                self.phase = LoopPhase::Idle;
            }
        }
    }

    pub fn abort_pending_start(&mut self) {
        self.active_turn = None;
        if !self.is_closed() {
            self.phase = LoopPhase::Idle;
        }
    }

    pub fn observe_effective_window(&mut self, window: u32) {
        if let Some(active) = self.active_turn.as_mut() {
            active.turn_config.context_window = window;
        }
    }

    pub fn observe_occupancy(&mut self, context: Option<qaqh_types::ContextUsage>) {
        if let Some(active) = self.active_turn.as_mut() {
            active.context = context;
        }
    }

    pub fn observe_streaming(&mut self, round: u32, block_id: qaqh_core_vocab::BlockId) {
        if self.active_turn.is_some() && !self.is_closed() {
            self.phase = LoopPhase::Streaming { round, block_id };
        }
    }

    pub fn enter_awaiting_interaction(&mut self, interaction_id: InteractionId, call_id: ToolCallId) {
        if self.active_turn.is_some() && !self.is_closed() {
            self.phase = LoopPhase::AwaitingInteraction {
                interaction_id,
                call_id,
            };
        }
    }

    pub fn exit_awaiting_interaction(&mut self) {
        if self.active_turn.is_some() && !self.is_closed() {
            let round = self.active_turn.as_ref().map_or(0, |active| active.round);
            self.phase = LoopPhase::ExecutingToolBatch { round };
        }
    }

    pub fn claim_handoff(&mut self, turn_id: &TurnId) -> bool {
        if self.handed_off_turn.as_ref() == Some(turn_id) {
            return false;
        }
        self.handed_off_turn = Some(turn_id.clone());
        true
    }

    pub fn release_handoff(&mut self, turn_id: &TurnId) {
        if self.handed_off_turn.as_ref() == Some(turn_id) {
            self.handed_off_turn = None;
        }
    }
}

impl ActiveTurnState {

    pub fn start(input: QueuedTurnInput, turn_id: TurnId, input_id: InputId) -> Self {
        let config = input.turn_config.clone();
        Self {
            turn_id,
            input_id,
            pending_input: input,
            round: 0,
            retry_budget: config.max_turn_retries,
            cancel_requested: false,
            folded_this_turn: false,
            finishing: false,
            accrued_usage: None,
            context: None,
            turn_config: config,
        }
    }
}

pub(crate) struct TurnRuntime {
    pub messages: Vec<qaqh_types::Message>,
    pub text_seed: Option<String>,

    pub stop_hook_active: bool,

    pub steers: Vec<String>,

    pub widget_contexts: Vec<serde_json::Value>,

    pub attempt_no: u32,

    pub side_usage: Option<UsageInfo>,

    pub trigger: Option<crate::session_input::InterAgentEnvelope>,

    pub cancel: watch::Sender<bool>,

    _cancel_rx: watch::Receiver<bool>,

    pub last_outcome: Option<crate::provider_job::ProviderOutcome>,

    pub retry: Option<crate::loop_provider::RetryPlan>,

    pub blocks: Option<crate::progress::AttemptBlocks>,

    pub incomplete_reason: Option<String>,

    pub hook_context: Vec<String>,

    pub pending_assistant: Option<qaqh_types::Message>,
}

impl TurnRuntime {
    pub(crate) fn new(trigger: Option<crate::session_input::InterAgentEnvelope>) -> Self {
        let (cancel, cancel_rx) = watch::channel(false);
        Self {
            messages: Vec::new(),
            text_seed: None,
            stop_hook_active: false,
            steers: Vec::new(),
            widget_contexts: Vec::new(),
            attempt_no: 0,
            side_usage: None,
            trigger,
            cancel,
            _cancel_rx: cancel_rx,
            last_outcome: None,
            retry: None,
            blocks: None,
            incomplete_reason: None,
            hook_context: Vec::new(),
            pending_assistant: None,
        }
    }
}
