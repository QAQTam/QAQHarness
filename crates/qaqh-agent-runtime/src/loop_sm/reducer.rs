//! 纯函数状态转移：确定性、无副作用、零异步，覆盖全部异常/取消/折叠/交接路径
//! （spec §1.1 冻结签名）。
//!
//! 唯一入口是 [`step`]。测量类数据（占用收敛窗口）由驱动器通过
//! [`LoopState::observe_effective_window`] / [`LoopState::observe_context`]
//! 注入；决策本身全部在本模块完成并与 v4.9 `run_turn` 的行为逐分支对齐：
//!
//! - 折叠/判死只发生在「将要发起 provider 轮次」的决策点（首轮、工具批次后、
//!   重发轮前），与旧 `handoff_pressure` 的轮头位置一致；
//! - `Stop` 终态不做折叠评估（旧实现 Stop 直接收口，下一轮检查从未发生）；
//! - 交接（`handed_off`）即终局，先于折叠评估短路；
//! - 取消请求在 awaiting-interaction 立即出终态，其余阶段在下一个完成型输入落
//!   `Cancelled`（批次排水内的 settle 先于收口由驱动器内联等待顺序保证）；
//! - `RequestInteraction`/`InteractionAnswered` 是 P5-3/P5-4 暂停-恢复交互面的
//!   预留转移：当前驱动器以 InteractionPort 内联等待收口，本转移由状态机
//!   测试覆盖。

use qaqh_core_vocab::{
    ActivityState, InputId, PermissionDecisionKind, ProviderFinish, TurnId, TurnPhase,
    TurnTerminal, UsageInfo,
};
use qaqh_types::ContextUsage;

use crate::handoff;

use super::effect::LoopEffect;
use super::input::{DeclaredToolUse, LoopInput};
use super::state::{ActiveTurnState, LoopPhase, LoopState, QueuedTurnInput};

/// 上下文压力评估结果（旧 `HandoffPressure` 的纯函数投影）。
enum Pressure {
    Idle,
    Fold,
    DeadEnd(ContextUsage),
}

/// 状态转移：`state` 就地更新，返回按序执行的效果清单。
pub fn step(state: &mut LoopState, input: LoopInput) -> Vec<LoopEffect> {
    match input {
        LoopInput::SendInput(queued) => on_send_input(state, queued),
        LoopInput::CancelTurn { turn_id } => on_cancel_turn(state, turn_id),
        LoopInput::TurnStarted { turn_id, input_id } => on_turn_started(state, turn_id, input_id),
        LoopInput::ProviderDelta { block_id, .. } => on_provider_delta(state, block_id),
        LoopInput::ProviderCompleted { round, finish, usage, tool_uses } => {
            on_provider_completed(state, round, finish, usage, tool_uses)
        }
        LoopInput::ProviderFailed { round, retryable, message } => {
            on_provider_failed(state, round, retryable, message)
        }
        LoopInput::ToolBatchSettled { round, handed_off, .. } => {
            on_tool_batch_settled(state, round, handed_off)
        }
        LoopInput::InteractionAnswered { decision, .. } => on_interaction_answered(state, decision),
        LoopInput::Abandon => on_abandon(state),
    }
}

// ── 输入处理 ─────────────────────────────────────────────────────────────

fn on_send_input(state: &mut LoopState, queued: QueuedTurnInput) -> Vec<LoopEffect> {
    // 已闭门（abandon / 交接封箱）：拒绝一切新输入（控制面在此前已回 Err）。
    if state.is_closed() {
        return Vec::new();
    }
    let merges_into_round =
        matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::Steer | qaqh_ringing_v3::InputPurpose::Interject);
    if state.active_turn.is_some() {
        // 活动回合在飞：Steer/Interject 的落块与文本合并是驱动器职责（立即落
        // Transcript 块、并入下一轮请求），状态机不改变阶段；其余排队等下一回合。
        if !merges_into_round {
            state.queued_inputs.push_back(queued);
        }
        return Vec::new();
    }
    // QueueOnly 语义：投递但不触发回合。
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
        // D1-1 §2.3：回合开跑携带当前 turn（cells 单权威靠它去重/排序）。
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
    // D1-1:终态已裁决(收口期)的取消是迟到空操作——provider 完成竞态下
    // finish_turn 先行,严禁再发 Cancelling 覆盖 cells 的 Idle 终态。
    if active.finishing {
        return Vec::new();
    }
    active.cancel_requested = true;
    let cancelling =
        LoopEffect::EmitTurnPhase { turn_id: turn.clone(), phase: TurnPhase::Cancelling };
    // D1-1 §2.3：取消发起同步进活动快照（cells 单权威接管 Cancelling 态）。
    let activity_cancel =
        LoopEffect::EmitActivity { state: ActivityState::Cancelling, turn_id: Some(turn.clone()) };
    // AwaitingInteraction 没有在飞的 provider/批次产出可等待：立即出取消终态
    // （在飞交互的清理由驱动器随取消信号收口，先于本效果执行）。
    if matches!(state.phase, LoopPhase::AwaitingInteraction { .. }) && !active.finishing {
        return std::iter::once(cancelling)
            .chain(std::iter::once(activity_cancel))
            .chain(finish_cancelled(state, turn))
            .collect();
    }
    vec![cancelling, activity_cancel]
}

fn on_turn_started(state: &mut LoopState, turn_id: TurnId, _input_id: InputId) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_mut() else {
        return Vec::new();
    };
    if active.finishing || active.turn_id != turn_id {
        return Vec::new();
    }
    active.round = 1;
    // 首轮轮头压力检查：last_context 是上一回合的实测占用，跨回合生效。
    pressure_effects(state, 1)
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
    // 占用读数更新：分母（收敛窗口）由驱动器经 observe_effective_window 注入；
    // vocab 用量的 input_tokens 即输入总量口径（与 handoff::total_input 同值）。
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
        // Stop 终态：不评估折叠（旧实现 Stop 直接收口，下一轮检查从未发生）。
        ProviderFinish::Stop => finish_completed(state, turn),
        ProviderFinish::ToolUse => {
            if tool_uses.is_empty() {
                // 工具终态但没有声明：模型响应不可用，如实判死。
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
        // MaxTokens/Error 终态：响应不完整或不可用（错误文案由驱动器从 outcome
        // 的 incomplete_reason 补齐，码面保持 provider_incomplete）。
        ProviderFinish::MaxTokens | ProviderFinish::Error => finish_failed(
            state,
            turn,
            "provider_incomplete",
            "provider returned an incomplete response",
        ),
        // 取消终态（词表完备性；驱动器取消路径统一走 ProviderFailed）。
        ProviderFinish::Cancelled => finish_cancelled(state, turn),
    }
}

fn on_provider_failed(
    state: &mut LoopState,
    _round: u32,
    retryable: bool,
    message: String,
) -> Vec<LoopEffect> {
    let (turn, cancel_requested, retryable_now, retry_round) = {
        let Some(active) = state.active_turn.as_mut() else {
            return Vec::new();
        };
        if active.finishing || matches!(state.phase, LoopPhase::Closed) {
            return Vec::new();
        }
        let turn = active.turn_id.clone();
        let cancel_requested = active.cancel_requested;
        let retryable_now =
            retryable && active.retry_budget > 0 && !active.folded_this_turn && !cancel_requested;
        if retryable_now {
            active.retry_budget -= 1;
        }
        (turn, cancel_requested, retryable_now, active.round)
    };
    if cancel_requested {
        return finish_cancelled(state, turn);
    }
    // turn 级重发预算：折叠轮不重发（watchdog Input 是 durable 事实，重发会
    // 重复注入）。重发前照旧做轮头压力评估（旧实现 continue 'rounds 后的
    // 轮头检查同位）。
    if retryable_now {
        return pressure_effects(state, retry_round);
    }
    let code = provider_failure_code(&message);
    finish_failed(state, turn, code, &message)
}

fn on_tool_batch_settled(state: &mut LoopState, _round: u32, handed_off: bool) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if active.finishing {
        // 取消/交接排水窗口内到达的批次结算：终态已裁决，只等待驱动器收口。
        return Vec::new();
    }
    let turn = active.turn_id.clone();
    if active.cancel_requested {
        return finish_cancelled(state, turn);
    }
    // 交接即终局：tool_result 已作为 durable 事实落库，不再回到模型。
    if handed_off {
        return finish_completed(state, turn);
    }
    let round = active.round;
    pressure_effects(state, round)
}

fn on_interaction_answered(
    state: &mut LoopState,
    _decision: PermissionDecisionKind,
) -> Vec<LoopEffect> {
    let Some(active) = state.active_turn.as_ref() else {
        return Vec::new();
    };
    if active.finishing || state.is_closed() {
        return Vec::new();
    }
    let round = active.round;
    state.phase = LoopPhase::ExecutingToolBatch { round };
    let turn = active.turn_id.clone();
    // 空声明的批次执行 = 恢复批次：驱动器据此续跑执行器内暂停的批次。
    vec![LoopEffect::ExecuteToolBatch { turn_id: turn, uses: Vec::new() }]
}

fn on_abandon(state: &mut LoopState) -> Vec<LoopEffect> {
    state.abandon();
    Vec::new()
}

// ── 终态与折叠的公共收口 ─────────────────────────────────────────────────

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

/// 「将要发起 provider 轮次」的轮头压力评估（首轮、批次后、重发轮前共用）。
fn pressure_effects(state: &mut LoopState, round: u32) -> Vec<LoopEffect> {
    let turn = match state.active_turn.as_ref() {
        Some(active) if !active.finishing => active.turn_id.clone(),
        _ => return Vec::new(),
    };
    match pressure(state) {
        Pressure::Idle => {
            if let Some(active) = state.active_turn.as_mut() {
                active.round = round;
            }
            state.phase = LoopPhase::RequestingProvider { round };
            vec![LoopEffect::CallProvider { turn_id: turn, round, messages: Vec::new() }]
        }
        Pressure::Fold => {
            let Some(active) = state.active_turn.as_mut() else {
                return Vec::new();
            };
            active.folded_this_turn = true;
            active.round = round;
            state.slimmed_turn = Some(turn.clone());
            state.phase = LoopPhase::FoldingForHandoff { round };
            vec![
                LoopEffect::FoldModelToolOutputs,
                LoopEffect::CallProvider { turn_id: turn, round, messages: Vec::new() },
            ]
        }
        Pressure::DeadEnd(context) => {
            let message = format!(
                "Context usage reached {}% ({} / {} tokens) after folding, \
                 and the model still did not call `handoff`; turn terminated.",
                context.used_pct(),
                context.used_tokens,
                context.window_tokens
            );
            finish_failed(state, turn, handoff::ERR_MISSING_DOC, &message)
        }
    }
}

/// 单一阈值收口：达到用户配置的 `auto_compact_threshold` 即折叠；
/// `0`（契约里的「关闭自动压缩」）时整个收口停手：那是用户明确的选择。
fn pressure(state: &LoopState) -> Pressure {
    let Some(active) = state.active_turn.as_ref() else {
        return Pressure::Idle;
    };
    let Some(threshold_pct) = handoff::threshold_pct(active.turn_config.auto_compact_threshold)
    else {
        return Pressure::Idle;
    };
    // 占用读数由驱动器按 `handoff::occupancy`(命中缓存并入)逐轮注入,
    // 与 v4.9 note_context 同口径。
    let Some(context) = active.context.clone() else {
        return Pressure::Idle;
    };
    if u16::from(context.used_pct()) < threshold_pct {
        return Pressure::Idle;
    }
    if state.slimmed_turn.as_ref() == Some(&active.turn_id) {
        return Pressure::DeadEnd(context);
    }
    Pressure::Fold
}

/// provider 失败码：超限不伪装成一般 provider 失败，分母已按实测收敛，
/// 原因必须写清。
fn provider_failure_code(message: &str) -> &'static str {
    if handoff::is_context_overflow(message) {
        "context_overflow"
    } else {
        "provider_failed"
    }
}

/// 失败 attempt 的已消耗用量累计（vocab 口径，字段逐项相加）。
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

