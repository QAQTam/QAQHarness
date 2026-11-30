use qaqh_core_vocab::{ActivityState, InputId, InteractionId, ToolCallId, TurnId, TurnPhase, TurnTerminal, UsageInfo};

use crate::ports::BoxFuture;

use super::effect::LoopEffect;
use super::input::{DeclaredToolUse, LoopInput};
use super::state::QueuedTurnInput;

pub enum DriverMsg {
    Effects(Vec<LoopEffect>),
    Shutdown,
}

pub enum Next {
    Input(LoopInput),
    FailTurn(String, String),
    Abort,
    None,
}

pub trait TurnEnginePorts: Send + Sync {
    fn session_id(&self) -> &str;

    fn emit_activity(&self, state: ActivityState, turn_id: Option<&TurnId>);

    fn request_interaction(&self, interaction_id: InteractionId, call_id: ToolCallId);

    fn turn_phase(&self, turn_id: &TurnId, phase: TurnPhase);

    fn start_turn<'a>(&'a self, turn_id: &'a TurnId, input_id: &'a InputId) -> BoxFuture<'a, Next>;

    fn call_provider<'a>(&'a self, turn_id: &'a TurnId, round: u32) -> BoxFuture<'a, Next>;

    fn execute_tool_batch<'a>(&'a self, turn_id: &'a TurnId, uses: Vec<DeclaredToolUse>) -> BoxFuture<'a, Next>;

    fn fold_model_tool_outputs<'a>(&'a self, turn_id: &'a TurnId) -> BoxFuture<'a, ()>;

    fn finish_turn<'a>(
        &'a self,
        turn_id: &'a TurnId,
        terminal: TurnTerminal,
        usage: Option<UsageInfo>,
    ) -> BoxFuture<'a, ()>;

    fn fail_turn<'a>(&'a self, turn_id: &'a TurnId, code: &'a str, message: &'a str) -> BoxFuture<'a, ()>;

    fn abort_pending_start(&self);

    fn start_next_queued_turn(&self) -> Vec<LoopEffect>;

    fn queued_input(&self) -> Option<QueuedTurnInput>;
}
