#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_core_vocab::{
    ActivityState, InputId, PermissionDecisionKind, ProviderFinish, TurnId, TurnPhase,
    TurnTerminal, UsageInfo,
};

use crate::context_manager::is_context_overflow;

use super::effect::LoopEffect;
use super::input::{ContextPressure, DeclaredToolUse, LoopInput};
use super::state::{ActiveTurnState, LoopPhase, LoopState, QueuedTurnInput};

pub fn step(state: &mut LoopState, input: LoopInput) -> Vec<LoopEffect> {
    match input {
        LoopInput::SendInput(queued) => on_send_input(state, queued),
        LoopInput::CancelTurn { turn_id } => on_cancel_turn(state, turn_id),
        LoopInput::TurnStarted { turn_id, input_id, pressure } => {
            on_turn_started(state, turn_id, input_id, pressure)
        }
        LoopInput::ProviderDelta { block_id, .. } => on_provider_delta(state, block_id),
        LoopInput::ProviderCompleted { round, finish, usage, tool_uses } => {
            on_provider_completed(state, round, finish, usage, tool_uses)
        }
        LoopInput::ProviderFailed { round, message } => on_provider_failed(state, round, message),
        LoopInput::ToolBatchSettled { round, directive, pressure, interaction, .. } => {
            on_tool_batch_settled(state, round, directive, pressure, interaction)
        }
        LoopInput::InteractionAnswered { interaction_id, decision } => {
            on_interaction_answered(state, interaction_id, decision)
        }
        LoopInput::Abandon => on_abandon(state),
    }
}

fn on_send_input(state: &mut LoopState, queued: QueuedTurnInput) -> Vec<LoopEffect> {

    if state.is_closed() {
        return Vec::new();
    }
    let merges_into_round =
        matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::Steer | qaqh_ringing_v3::InputPurpose::Interject);
    if state.active_turn.is_some() {

        if !merges_into_round {
            state.queued_inputs.push_back(queued);
        }
        return Vec::new();
    }

    if matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::QueueOnly) {
        state.queued_inputs.push_back(queued);
        return Vec::new();
    }
    let turn_id = TurnId::new(format!("turn_{}", ulid::Ulid::generate()))
        .expect("turn id is kernel-generated ulid text");
    let input_id = InputId::new(
        queued
            .message_id
            .clone()
            .unwrap_or_else(|| format!("input_{}", ulid::Ulid::generate())),
    )
    .expect("input id is kernel-generated non-empty text");
    state.active_turn = Some(ActiveTurnState::start(queued, turn_id.clone(), input_id.clone()));
    vec![
        LoopEffect::PersistStartTurn { turn_id: turn_id.clone(), input_id },

        LoopEffect::EmitActivity { state: ActivityState::Running, turn_id: Some(turn_id) },
    ]
}

fn on_cancel_turn(state: &mut LoopState, turn_id: Option<TurnId>) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if let Some(want) = turn_id
        && want != active.turn_id
    {
        return Vec::new();
    }
    let turn = active.turn_id.clone();
    let active = state.active_turn.as_mut().expect("active turn checked above");

    if active.finishing {
        return Vec::new();
    }
    active.cancel_requested = true;
    let cancelling =
        LoopEffect::EmitTurnPhase { turn_id: turn.clone(), phase: TurnPhase::Cancelling };

    let activity_cancel =
        LoopEffect::EmitActivity { state: ActivityState::Cancelling, turn_id: Some(turn.clone()) };

    if matches!(state.phase, LoopPhase::AwaitingInteraction { .. }) && !active.finishing {
        return std::iter::once(cancelling)
            .chain(std::iter::once(activity_cancel))
            .chain(finish_cancelled(state, turn))
            .collect();
    }
    vec![cancelling, activity_cancel]
}

fn on_turn_started(
    state: &mut LoopState,
    turn_id: TurnId,
    _input_id: InputId,
    pressure: ContextPressure,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_mut() else {
        return Vec::new();
    };
    if active.finishing || active.turn_id != turn_id {
        return Vec::new();
    }
    active.round = 1;

    pressure_effects(state, 1, pressure)
}

fn on_provider_delta(
    state: &mut LoopState,
    block_id: qaqh_core_vocab::BlockId,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if active.finishing || state.is_closed() {
        return Vec::new();
    }
    let round = active.round;
    state.phase = LoopPhase::Streaming { round, block_id };
    Vec::new()
}

fn on_provider_completed(
    state: &mut LoopState,
    round: u32,
    finish: ProviderFinish,
    usage: Option<UsageInfo>,
    tool_uses: Vec<DeclaredToolUse>,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_mut() else {
        return Vec::new();
    };
    if active.finishing || matches!(state.phase, LoopPhase::Closed) {
        return Vec::new();
    }

    if let Some(observed) = usage.as_ref()
        && active.turn_config.context_window > 0
    {
        state.last_context = Some(observed.clone());
    }
    add_usage(&mut active.accrued_usage, usage);
    let turn = active.turn_id.clone();
    if active.cancel_requested {
        return finish_cancelled(state, turn);
    }
    match finish {

        ProviderFinish::Stop => finish_completed(state, turn),
        ProviderFinish::ToolUse => {
            if tool_uses.is_empty() {

                finish_failed(
                    state,
                    turn,
                    "provider_incomplete",
                    "provider returned a tool-use finish without tool declarations",
                )
            } else {
                state.phase = LoopPhase::ExecutingToolBatch { round };
                vec![LoopEffect::ExecuteToolBatch { turn_id: turn, uses: tool_uses }]
            }
        }

        ProviderFinish::MaxTokens | ProviderFinish::Error => finish_failed(
            state,
            turn,
            "provider_incomplete",
            "provider returned an incomplete response",
        ),

        ProviderFinish::Cancelled => finish_cancelled(state, turn),
    }
}

fn on_provider_failed(
    state: &mut LoopState,
    _round: u32,
    message: String,
) -> Vec<LoopEffect> {
    let (turn, cancel_requested) = {
        let Some(active) = state.active_turn.as_ref() else {
            return Vec::new();
        };
        if active.finishing || matches!(state.phase, LoopPhase::Closed) {
            return Vec::new();
        }
        (active.turn_id.clone(), active.cancel_requested)
    };
    if cancel_requested {
        return finish_cancelled(state, turn);
    }
    let code = provider_failure_code(&message);
    finish_failed(state, turn, code, &message)
}

fn on_tool_batch_settled(
    state: &mut LoopState,
    _round: u32,
    directive: qaqh_tool_core::v2::TurnDirective,
    pressure: ContextPressure,
    interaction: Option<(qaqh_core_vocab::InteractionId, qaqh_core_vocab::ToolCallId)>,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if active.finishing {

        return Vec::new();
    }
    let turn = active.turn_id.clone();
    if active.cancel_requested {
        return finish_cancelled(state, turn);
    }

    match directive {
        qaqh_tool_core::v2::TurnDirective::TerminateTurn { .. } => {
            return finish_completed(state, turn);
        }
        qaqh_tool_core::v2::TurnDirective::PauseForInteraction => {
            let Some((interaction_id, call_id)) = interaction else {
                return finish_failed(
                    state,
                    turn,
                    "interaction_pause_invalid",
                    "pause directive without interaction identity",
                );
            };
            state.enter_awaiting_interaction(interaction_id.clone(), call_id.clone());
            return vec![LoopEffect::RequestInteraction { interaction_id, call_id }];
        }
        qaqh_tool_core::v2::TurnDirective::Continue => {}
    }
    let round = active.round;
    pressure_effects(state, round, pressure)
}

fn on_interaction_answered(
    state: &mut LoopState,
    interaction_id: qaqh_core_vocab::InteractionId,
    _decision: PermissionDecisionKind,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if active.finishing || state.is_closed() {
        return Vec::new();
    }
    if !matches!(
        &state.phase,
        LoopPhase::AwaitingInteraction { interaction_id: awaiting, .. }
            if awaiting == &interaction_id
    ) {
        return Vec::new();
    }
    let round = active.round;
    state.phase = LoopPhase::ExecutingToolBatch { round };
    let turn = active.turn_id.clone();

    vec![
        LoopEffect::ExecuteToolBatch { turn_id: turn.clone(), uses: Vec::new() },
        LoopEffect::EmitActivity { state: ActivityState::Running, turn_id: Some(turn) },
    ]
}

fn on_abandon(state: &mut LoopState) -> Vec<LoopEffect> {
    state.abandon();
    Vec::new()
}

fn finish_completed(state: &mut LoopState, turn: TurnId) -> Vec<LoopEffect> {
    finish_turn(state, turn, TurnTerminal::Completed)
}

fn finish_cancelled(state: &mut LoopState, turn: TurnId) -> Vec<LoopEffect> {
    finish_turn(
        state,
        turn,
        TurnTerminal::Cancelled { code: "turn_cancelled".to_string() },
    )
}

fn finish_failed(state: &mut LoopState, turn: TurnId, code: &str, message: &str) -> Vec<LoopEffect> {
    finish_turn(
        state,
        turn,
        TurnTerminal::Failed { code: code.to_string(), message: message.to_string() },
    )
}

fn finish_turn(state: &mut LoopState, turn: TurnId, terminal: TurnTerminal) -> Vec<LoopEffect> {
    mark_finishing(state, &turn);
    let usage = state
        .active_turn
        .as_mut()
        .and_then(|active| active.accrued_usage.take());
    vec![
        LoopEffect::FinishTurn { turn_id: turn.clone(), terminal, usage },
        LoopEffect::EmitActivity { state: ActivityState::Idle, turn_id: Some(turn.clone()) },
        LoopEffect::ScheduleNextQueuedTurn,
    ]
}

fn mark_finishing(state: &mut LoopState, turn_id: &TurnId) {
    if let Some(active) = state
        .active_turn
        .as_mut()
        .filter(|active| &active.turn_id == turn_id)
    {
        active.finishing = true;
    }
}

fn pressure_effects(state: &mut LoopState, round: u32, pressure: ContextPressure) -> Vec<LoopEffect> {
    let turn = match state.active_turn.as_ref() {
        Some(active) if !active.finishing => active.turn_id.clone(),
        _ => return Vec::new(),
    };
    match pressure {
        ContextPressure::Normal => {
            if let Some(active) = state.active_turn.as_mut() {
                active.round = round;
            }
            state.phase = LoopPhase::RequestingProvider { round };
            vec![LoopEffect::CallProvider { turn_id: turn, round }]
        }
        ContextPressure::Fold => {
            let Some(active) = state.active_turn.as_mut() else {
                return Vec::new();
            };
            active.folded_this_turn = true;
            active.round = round;
            state.phase = LoopPhase::FoldingContext { round };
            vec![
                LoopEffect::FoldModelToolOutputs,
                LoopEffect::CallProvider { turn_id: turn, round },
            ]
        }
        ContextPressure::Exhausted { code, message } => {
            finish_failed(state, turn, &code, &message)
        }
    }
}

fn provider_failure_code(message: &str) -> &'static str {
    if is_context_overflow(message) {
        "context_overflow"
    } else {
        "provider_failed"
    }
}

pub(crate) fn add_usage(accrued: &mut Option<UsageInfo>, add: Option<UsageInfo>) {
    let Some(add) = add else {
        return;
    };
    let Some(base) = accrued.as_mut() else {
        *accrued = Some(add);
        return;
    };
    base.input_tokens += add.input_tokens;
    base.output_tokens += add.output_tokens;
    base.cached_input_tokens = match (base.cached_input_tokens, add.cached_input_tokens) {
        (Some(base_cached), Some(add_cached)) => Some(base_cached + add_cached),
        (None, add_cached) => add_cached,
        (base_cached, None) => base_cached,
    };
    base.reasoning_tokens = match (base.reasoning_tokens, add.reasoning_tokens) {
        (Some(base_reasoning), Some(add_reasoning)) => Some(base_reasoning + add_reasoning),
        (None, add_reasoning) => add_reasoning,
        (base_reasoning, None) => base_reasoning,
    };
}
