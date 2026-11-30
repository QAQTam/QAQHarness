#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_core_vocab::{
    PermissionDecisionKind, ProviderFinish, ToolCallId, TurnTerminal, UsageInfo,
};
use qaqh_ringing_v3::InputPurpose;

use super::effect::LoopEffect;
use super::input::{ContextPressure, DeclaredToolUse, LoopInput, SettledToolOutcome};
use super::reducer::step;
use super::state::{LoopPhase, LoopState, QueuedTurnInput, TurnConfig};

fn config(window: u32, threshold: f64) -> TurnConfig {
    TurnConfig {
        context_window: window,
        auto_compact_threshold: threshold,
    }
}

fn input(text: &str) -> QueuedTurnInput {
    QueuedTurnInput {
        text: text.to_string(),
        message_id: Some(format!("in-{text}")),
        as_system: false,
        purpose: InputPurpose::TriggerTurn,
        widget_context: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
        turn_config: config(1000, 0.0),
    }
}

fn usage(input_tokens: u64) -> Option<UsageInfo> {
    Some(UsageInfo {
        input_tokens,
        output_tokens: 5,
        cached_input_tokens: None,
        reasoning_tokens: None,
    })
}

fn use_of(call: &str) -> DeclaredToolUse {
    DeclaredToolUse {
        call_id: ToolCallId::new(call.to_string()).expect("call id"),
        tool_name: "probe".to_string(),
        input: serde_json::json!({}),
    }
}

fn settled(call: &str, ok: bool) -> SettledToolOutcome {
    SettledToolOutcome {
        call_id: ToolCallId::new(call.to_string()).expect("call id"),
        tool_name: "probe".to_string(),
        ok,
        model_text: String::new(),
    }
}

#[test]
fn sm_cancelling_while_awaiting_interaction_emits_cancel_terminal_without_provider_retry() {
    let mut state = LoopState::new();
    let effects = step(&mut state, LoopInput::SendInput(input("hi")));
    assert!(matches!(effects[0], LoopEffect::PersistStartTurn { .. }), "{effects:?}");
    let LoopPhase::Idle = state.phase else {
        panic!("回合尚未 start，阶段保持 Idle");
    };

    let (turn_id, input_id) = {
        let active = state.active_turn.as_ref().expect("active");
        (active.turn_id.clone(), active.input_id.clone())
    };
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });
    let round = state.active_turn.as_ref().expect("active").round;
    state.enter_awaiting_interaction(
        qaqh_core_vocab::InteractionId::new("int_1".to_string()).expect("int id"),
        ToolCallId::new("call_1".to_string()).expect("call id"),
    );
    assert!(matches!(state.phase, LoopPhase::AwaitingInteraction { .. }));

    let effects = step(&mut state, LoopInput::CancelTurn { turn_id: Some(turn_id) });
    assert!(
        matches!(&effects[0], LoopEffect::EmitTurnPhase { phase: qaqh_core_vocab::TurnPhase::Cancelling, .. }),
        "先公告 Cancelling 阶段: {effects:?}"
    );
    let LoopEffect::FinishTurn { terminal, .. } = &effects[2] else {

        panic!("取消必须立即出终态效果: {effects:?}");
    };
    assert!(matches!(terminal, TurnTerminal::Cancelled { .. }));
    assert!(
        !effects.iter().any(|effect| matches!(effect, LoopEffect::CallProvider { .. })),
        "取消路径严禁 provider 重发: {effects:?}"
    );
    assert!(
        effects.iter().any(|effect| matches!(effect, LoopEffect::ScheduleNextQueuedTurn)),
        "终态后允许排水排队输入"
    );

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round,
        finish: ProviderFinish::Stop,
        usage: usage(10),
        tool_uses: Vec::new(),
    });
    assert!(effects.is_empty(), "finishing 后完成型输入无效: {effects:?}");
}

#[test]
fn sm_cancel_requested_then_provider_stop_settles_cancelled() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });
    let round = state.active_turn.as_ref().expect("active").round;

    let effects = step(&mut state, LoopInput::CancelTurn { turn_id: Some(turn_id.clone()) });
    assert!(
        matches!(
            &effects[0],
            LoopEffect::EmitTurnPhase { phase: qaqh_core_vocab::TurnPhase::Cancelling, .. }
        ),
        "在飞取消只公告 Cancelling，不收口: {effects:?}"
    );
    assert!(
        state.active_turn.as_ref().expect("active").cancel_requested,
        "取消请求必须已置位"
    );

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round,
        finish: ProviderFinish::Stop,
        usage: usage(10),
        tool_uses: Vec::new(),
    });
    let LoopEffect::FinishTurn { terminal, .. } = &effects[0] else {
        panic!("取消竞态必须立即出终态: {effects:?}");
    };
    assert!(
        matches!(terminal, TurnTerminal::Cancelled { .. }),
        "cancel_requested 后 provider Stop 不得以 Completed 抢跑: {terminal:?}"
    );
}

#[test]
fn sm_context_pressure_signal_folds_once_then_fails_on_exhausted() {
    let mut state = LoopState::new();
    let mut queued = input("hi");
    queued.turn_config = config(1000, 0.8);
    step(&mut state, LoopInput::SendInput(queued));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    let effects = step(&mut state, LoopInput::TurnStarted {
        turn_id: turn_id.clone(),
        input_id,
        pressure: ContextPressure::Normal,
    });
    assert!(matches!(effects[0], LoopEffect::CallProvider { round: 1, .. }), "{effects:?}");

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: usage(900),
        tool_uses: vec![use_of("call_1")],
    });
    assert!(matches!(effects[0], LoopEffect::ExecuteToolBatch { .. }), "{effects:?}");
    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![settled("call_1", true)],
        directive: qaqh_tool_core::v2::TurnDirective::Continue,
        pressure: ContextPressure::Fold,
        interaction: None,
    });
    assert!(matches!(effects[0], LoopEffect::FoldModelToolOutputs), "{effects:?}");
    assert!(matches!(effects[1], LoopEffect::CallProvider { round: 1, .. }), "{effects:?}");
    assert!(matches!(state.phase, LoopPhase::FoldingContext { .. }));
    assert!(state.active_turn.as_ref().expect("active").folded_this_turn);

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: usage(950),
        tool_uses: vec![use_of("call_2")],
    });
    assert!(matches!(effects[0], LoopEffect::ExecuteToolBatch { .. }));
    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![settled("call_2", true)],
        directive: qaqh_tool_core::v2::TurnDirective::Continue,
        pressure: ContextPressure::Exhausted {
            code: "context_exhausted".to_string(),
            message: "pressure dead end".to_string(),
        },
        interaction: None,
    });
    let LoopEffect::FinishTurn { terminal, .. } = &effects[0] else {
        panic!("二次压线必须判死: {effects:?}");
    };
    let TurnTerminal::Failed { code, message } = terminal else {
        panic!("判死是 Failed 终态: {terminal:?}");
    };
    assert_eq!(code, "context_exhausted");
    assert_eq!(message, "pressure dead end");
}

#[test]
fn sm_handoff_tool_seals_turn_and_never_schedules_extra_provider_round() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hand off please")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: usage(20),
        tool_uses: vec![DeclaredToolUse {
            call_id: ToolCallId::new("call_handoff".to_string()).expect("call id"),
            tool_name: crate::control_plane::CONTROL_PLANE_TOOLS[1].name.to_string(),
            input: serde_json::json!({}),
        }],
    });
    assert!(matches!(effects[0], LoopEffect::ExecuteToolBatch { .. }));

    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![settled("call_handoff", true)],
        directive: qaqh_tool_core::v2::TurnDirective::TerminateTurn { sealed: true },
        pressure: ContextPressure::Normal,
        interaction: None,
    });
    let LoopEffect::FinishTurn { terminal, usage, .. } = &effects[0] else {
        panic!("交接即终局: {effects:?}");
    };
    assert!(matches!(terminal, TurnTerminal::Completed), "{terminal:?}");
    assert_eq!(usage.as_ref().map(|u| u.input_tokens), Some(20));
    assert!(
        !effects.iter().any(|effect| matches!(effect, LoopEffect::CallProvider { .. })),
        "交接后严禁再排 provider 轮次: {effects:?}"
    );
}

#[test]
fn sm_queued_input_drains_only_after_turn_finished() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("first")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });

    let effects = step(&mut state, LoopInput::SendInput(input("second")));
    assert!(effects.is_empty(), "回合在飞时入队无效果: {effects:?}");
    assert_eq!(state.queued_inputs.len(), 1);

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::Stop,
        usage: usage(15),
        tool_uses: Vec::new(),
    });
    assert!(matches!(effects[0], LoopEffect::FinishTurn { terminal: TurnTerminal::Completed, .. }), "{effects:?}");
    assert!(matches!(effects[2], LoopEffect::ScheduleNextQueuedTurn), "{effects:?}");
    assert_eq!(state.queued_inputs.len(), 1, "状态机只发排水信号，弹出由驱动器执行");

    state.clear_active(&turn_id);
    let next = state.queued_inputs.pop_front().expect("queued input");
    let effects = step(&mut state, LoopInput::SendInput(next));
    assert!(matches!(effects[0], LoopEffect::PersistStartTurn { .. }), "{effects:?}");
    assert!(state.active_turn.is_some());
    assert!(matches!(state.phase, LoopPhase::Idle));
}

#[test]
fn sm_interaction_answered_resumes_tool_batch_phase() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });
    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: None,
        tool_uses: vec![use_of("call_1")],
    });
    assert!(matches!(effects[0], LoopEffect::ExecuteToolBatch { .. }));
    let interaction_id = qaqh_core_vocab::InteractionId::new("int_2".to_string()).expect("int id");
    state.enter_awaiting_interaction(interaction_id.clone(), ToolCallId::new("call_1".to_string()).expect("call id"));

    let effects = step(&mut state, LoopInput::InteractionAnswered {
        interaction_id,
        decision: PermissionDecisionKind::Approved,
    });
    assert!(matches!(&effects[0], LoopEffect::ExecuteToolBatch { uses, .. } if uses.is_empty()), "{effects:?}");
    assert!(matches!(state.phase, LoopPhase::ExecutingToolBatch { .. }));
}

#[test]
fn sm_pause_directive_enters_awaiting_interaction_and_emits_request() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id, pressure: ContextPressure::Normal });
    step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: None,
        tool_uses: vec![use_of("call_1")],
    });
    let interaction_id = qaqh_core_vocab::InteractionId::new("int_pause".to_string()).expect("int id");
    let call_id = ToolCallId::new("call_1".to_string()).expect("call id");
    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![],
        directive: qaqh_tool_core::v2::TurnDirective::PauseForInteraction,
        pressure: ContextPressure::Normal,
        interaction: Some((interaction_id.clone(), call_id.clone())),
    });
    assert!(
        matches!(&effects[0], LoopEffect::RequestInteraction { interaction_id: got, .. } if got == &interaction_id),
        "挂起必须发射 RequestInteraction: {effects:?}"
    );
    assert!(matches!(state.phase, LoopPhase::AwaitingInteraction { .. }));

    let effects = step(&mut state, LoopInput::InteractionAnswered {
        interaction_id,
        decision: PermissionDecisionKind::Approved,
    });
    assert!(matches!(&effects[0], LoopEffect::ExecuteToolBatch { uses, .. } if uses.is_empty()));
    assert!(matches!(state.phase, LoopPhase::ExecutingToolBatch { .. }));
}

#[test]
fn sm_interaction_answered_outside_awaiting_or_with_wrong_id_is_ignored() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id, input_id, pressure: ContextPressure::Normal });
    step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: None,
        tool_uses: vec![use_of("call_1")],
    });
    let right_id = qaqh_core_vocab::InteractionId::new("int_right".to_string()).expect("int id");
    let wrong_id = qaqh_core_vocab::InteractionId::new("int_wrong".to_string()).expect("int id");

    let early = step(&mut state, LoopInput::InteractionAnswered {
        interaction_id: right_id.clone(),
        decision: PermissionDecisionKind::Approved,
    });
    assert!(early.is_empty());

    step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![],
        directive: qaqh_tool_core::v2::TurnDirective::PauseForInteraction,
        pressure: ContextPressure::Normal,
        interaction: Some((right_id, ToolCallId::new("call_1".to_string()).expect("call id"))),
    });
    let mismatched = step(&mut state, LoopInput::InteractionAnswered {
        interaction_id: wrong_id,
        decision: PermissionDecisionKind::Approved,
    });
    assert!(mismatched.is_empty());
    assert!(matches!(state.phase, LoopPhase::AwaitingInteraction { .. }));
}

#[test]
fn sm_pause_directive_without_identity_fails_closed() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id, input_id, pressure: ContextPressure::Normal });
    step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: None,
        tool_uses: vec![use_of("call_1")],
    });
    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![],
        directive: qaqh_tool_core::v2::TurnDirective::PauseForInteraction,
        pressure: ContextPressure::Normal,
        interaction: None,
    });
    let LoopEffect::FinishTurn { terminal, .. } = &effects[0] else {
        panic!("无身份挂起必须 fail-closed 判死: {effects:?}");
    };
    assert!(matches!(terminal, TurnTerminal::Failed { code, .. } if code == "interaction_pause_invalid"));
}
