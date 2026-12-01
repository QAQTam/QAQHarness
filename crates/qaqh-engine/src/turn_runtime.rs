#![cfg_attr(not(test), forbid(unsafe_code))]

use tokio::sync::watch;

use qaqh_protocol::UsageInfo;

use crate::model_layers::RetryLayer;
use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_input::InterAgentEnvelope;

pub(crate) struct TurnRuntime {
    pub messages: Vec<qaqh_llm::message::Message>,
    pub text_seed: Option<String>,

    pub stop_hook_active: bool,

    pub steers: Vec<String>,

    pub widget_contexts: Vec<serde_json::Value>,

    pub attempt_no: u32,

    pub retries_left: u32,

    pub side_usage: Option<UsageInfo>,

    pub trigger: Option<InterAgentEnvelope>,

    pub cancel: watch::Sender<bool>,

    _cancel_rx: watch::Receiver<bool>,

    pub last_outcome: Option<ProviderOutcome>,

    pub blocks: Option<AttemptBlocks>,

    pub incomplete_reason: Option<String>,

    pub hook_context: Vec<String>,

    pub pending_assistant: Option<qaqh_llm::message::Message>,
}

impl TurnRuntime {
    pub(crate) fn new(trigger: Option<InterAgentEnvelope>) -> Self {
        let (cancel, cancel_rx) = watch::channel(false);
        Self {
            messages: Vec::new(),
            text_seed: None,
            stop_hook_active: false,
            steers: Vec::new(),
            widget_contexts: Vec::new(),
            attempt_no: 0,
            retries_left: RetryLayer::default().budget(),
            side_usage: None,
            trigger,
            cancel,
            _cancel_rx: cancel_rx,
            last_outcome: None,
            blocks: None,
            incomplete_reason: None,
            hook_context: Vec::new(),
            pending_assistant: None,
        }
    }
}
