
use qaqh_core_vocab::{
    ActivityState, InputId, InteractionId, ToolCallId, TurnId, TurnPhase, TurnTerminal, UsageInfo,
};
use qaqh_types::Message;

use super::input::DeclaredToolUse;

#[derive(Debug, Clone)]
pub enum LoopEffect {
    PersistStartTurn { turn_id: TurnId, input_id: InputId },
    EmitActivity { state: ActivityState, turn_id: Option<TurnId> },
    EmitTurnPhase { turn_id: TurnId, phase: TurnPhase },
    CallProvider { turn_id: TurnId, round: u32, messages: Vec<Message> },
    ExecuteToolBatch { turn_id: TurnId, uses: Vec<DeclaredToolUse> },
    RequestInteraction { interaction_id: InteractionId, call_id: ToolCallId },
    FoldModelToolOutputs,
    FinishTurn { turn_id: TurnId, terminal: TurnTerminal, usage: Option<UsageInfo> },
    ScheduleNextQueuedTurn,
}
