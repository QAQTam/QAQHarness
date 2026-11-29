//! 纯状态机表驱动测试（spec §4.1）：零 Tokio runtime，直接喂 `LoopInput`
//! 断言效果序列与状态转移。

use qaqh_core_vocab::{
    PermissionDecisionKind, ProviderFinish, ToolCallId, TurnTerminal, UsageInfo,
};
use qaqh_ringing_v3::InputPurpose;

use super::effect::LoopEffect;
use super::input::{DeclaredToolUse, LoopInput, SettledToolOutcome};
use super::reducer::step;
use super::state::{LoopPhase, LoopState, QueuedTurnInput, TurnConfig};

fn config(window: u32, threshold: f64) -> TurnConfig {
    TurnConfig {
        context_window: window,
        auto_compact_threshold: threshold,
        max_turn_retries: 1,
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

/// spec §4.1-1：AwaitingInteraction 期间的取消立即出 Cancelled 终态，
/// 绝不触发 provider 重发。
#[test]
fn sm_cancelling_while_awaiting_interaction_emits_cancel_terminal_without_provider_retry() {
    let mut state = LoopState::new();
    let effects = step(&mut state, LoopInput::SendInput(input("hi")));
    assert!(matches!(effects[0], LoopEffect::PersistStartTurn { .. }), "{effects:?}");
    let LoopPhase::Idle = state.phase else {
        panic!("回合尚未 start，阶段保持 Idle");
    };

    // TurnStarted 驱动进入 provider 轮次；批次内升起交互（驱动器注入）。
    let (turn_id, input_id) = {
        let active = state.active_turn.as_ref().expect("active");
        (active.turn_id.clone(), active.input_id.clone())
    };
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });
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
        // D1-1:[1] 现为 EmitActivity(Cancelling) 活动同步,终态效果移至 [2]。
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
    // 终态已裁决：后续完成型输入不再产生效果。
    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round,
        finish: ProviderFinish::Stop,
        usage: usage(10),
        tool_uses: Vec::new(),
    });
    assert!(effects.is_empty(), "finishing 后完成型输入无效: {effects:?}");
}

/// 取消请求与 provider 完成的竞态：provider 在飞时 CancelTurn 只置位
/// `cancel_requested` 并公告 Cancelling，不立即收口；随后 ProviderCompleted
/// 到达——终态必须按 Cancelled 收口，绝不以 Completed 抢跑（终态真值错误
/// + 以完成身份回传父会话双重病害）。旧实现先 match finish → Stop 走
/// finish_completed，本用例必红。
#[test]
fn sm_cancel_requested_then_provider_stop_settles_cancelled() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });
    let round = state.active_turn.as_ref().expect("active").round;

    // 取消请求：仅置位 + 公告 Cancelling（在飞 provider 有产出可等）。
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

    // 竞态收口：provider 随后正常返回 Stop——必须按 Cancelled 终态收口。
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

/// spec §4.1-2：上下文压力折叠一次，二次仍压线判死（handoff_missing）。
#[test]
fn sm_context_pressure_folds_once_then_fails_on_second_dead_end() {
    let mut state = LoopState::new();
    let mut queued = input("hi");
    queued.turn_config = config(1000, 0.8);
    step(&mut state, LoopInput::SendInput(queued));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    let effects = step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });
    assert!(matches!(effects[0], LoopEffect::CallProvider { round: 1, .. }), "{effects:?}");

    // 第一轮结束（工具调用），占用 90% 超阈值 → 折叠一次。
    // (占用读数由驱动器经 observe_occupancy 注入;测试直填。)
    state
        .active_turn
        .as_mut()
        .expect("active")
        .context = qaqh_types::ContextUsage::new(900, 1000);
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
        handed_off: false,
    });
    assert!(matches!(effects[0], LoopEffect::FoldModelToolOutputs), "{effects:?}");
    assert!(matches!(effects[1], LoopEffect::CallProvider { round: 1, .. }), "{effects:?}");
    assert!(matches!(state.phase, LoopPhase::FoldingForHandoff { .. }));
    assert_eq!(state.slimmed_turn.as_ref(), Some(&turn_id));

    // 折叠后模型继续调用工具且占用仍压线 → 判死。
    state
        .active_turn
        .as_mut()
        .expect("active")
        .context = qaqh_types::ContextUsage::new(950, 1000);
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
        handed_off: false,
    });
    let LoopEffect::FinishTurn { terminal, .. } = &effects[0] else {
        panic!("二次压线必须判死: {effects:?}");
    };
    let TurnTerminal::Failed { code, .. } = terminal else {
        panic!("判死是 Failed 终态: {terminal:?}");
    };
    assert_eq!(code, crate::handoff::ERR_MISSING_DOC);
}

/// spec §4.1-3：交接工具结算即封箱完成，绝不再排一轮 provider。
#[test]
fn sm_handoff_tool_seals_turn_and_never_schedules_extra_provider_round() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hand off please")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });

    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::ToolUse,
        usage: usage(20),
        tool_uses: vec![DeclaredToolUse {
            call_id: ToolCallId::new("call_handoff".to_string()).expect("call id"),
            tool_name: crate::handoff::TOOL_NAME.to_string(),
            input: serde_json::json!({}),
        }],
    });
    assert!(matches!(effects[0], LoopEffect::ExecuteToolBatch { .. }));

    let effects = step(&mut state, LoopInput::ToolBatchSettled {
        round: 1,
        results: vec![settled("call_handoff", true)],
        handed_off: true,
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

/// spec §4.1-4：排队输入只在回合终结后排空。
#[test]
fn sm_queued_input_drains_only_after_turn_finished() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("first")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });

    // 回合在飞：第二条入队，无效果。
    let effects = step(&mut state, LoopInput::SendInput(input("second")));
    assert!(effects.is_empty(), "回合在飞时入队无效果: {effects:?}");
    assert_eq!(state.queued_inputs.len(), 1);

    // Stop 终态：FinishTurn + 排队排水信号。
    let effects = step(&mut state, LoopInput::ProviderCompleted {
        round: 1,
        finish: ProviderFinish::Stop,
        usage: usage(15),
        tool_uses: Vec::new(),
    });
    assert!(matches!(effects[0], LoopEffect::FinishTurn { terminal: TurnTerminal::Completed, .. }), "{effects:?}");
    assert!(matches!(effects[2], LoopEffect::ScheduleNextQueuedTurn), "{effects:?}");
    assert_eq!(state.queued_inputs.len(), 1, "状态机只发排水信号，弹出由驱动器执行");

    // 驱动器排水：清活动槽 → 弹队首 → 重新 SendInput 步进。
    state.clear_active(&turn_id);
    let next = state.queued_inputs.pop_front().expect("queued input");
    let effects = step(&mut state, LoopInput::SendInput(next));
    assert!(matches!(effects[0], LoopEffect::PersistStartTurn { .. }), "{effects:?}");
    assert!(state.active_turn.is_some());
    assert!(matches!(state.phase, LoopPhase::Idle));
}

/// 预留转移：InteractionAnswered 回到工具批次执行态（P5-3/P5-4 暂停-恢复
/// 交互面的语义锚点）。
#[test]
fn sm_interaction_answered_resumes_tool_batch_phase() {
    let mut state = LoopState::new();
    step(&mut state, LoopInput::SendInput(input("hi")));
    let turn_id = state.active_turn.as_ref().expect("active").turn_id.clone();
    let input_id = state.active_turn.as_ref().expect("active").input_id.clone();
    step(&mut state, LoopInput::TurnStarted { turn_id: turn_id.clone(), input_id });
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
