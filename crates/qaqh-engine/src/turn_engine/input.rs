#![cfg_attr(not(test), forbid(unsafe_code))]

use super::state::QueuedTurnInput;
use qaqh_core_vocab::{
    AssistantBlockKind, BlockId, InputId, InteractionId, PermissionDecisionKind, ProviderFinish,
    ToolCallId, TurnId, UsageInfo,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredToolUse {
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub input: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettledToolOutcome {
    pub call_id: ToolCallId,
    pub tool_name: String,

    pub ok: bool,

    pub model_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextPressure {
    Normal,
    Fold,
    Exhausted { code: String, message: String },
}

#[derive(Debug, Clone)]
pub enum LoopInput {
    SendInput(QueuedTurnInput),
    CancelTurn { turn_id: Option<TurnId> },
    TurnStarted { turn_id: TurnId, input_id: InputId, pressure: ContextPressure },
    ProviderDelta { block_id: BlockId, kind: AssistantBlockKind, text: String },
    ProviderCompleted {
        round: u32,
        finish: ProviderFinish,
        usage: Option<UsageInfo>,
        tool_uses: Vec<DeclaredToolUse>,
    },
    ProviderFailed { round: u32, message: String },
    ToolBatchSettled {
        round: u32,
        results: Vec<SettledToolOutcome>,
        directive: qaqh_tool_core::v2::TurnDirective,
        pressure: ContextPressure,
        interaction: Option<(InteractionId, ToolCallId)>,
    },
    InteractionAnswered { interaction_id: InteractionId, decision: PermissionDecisionKind },
    Abandon,
}
