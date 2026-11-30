//! 回合交互（权限 / ask）落库与阶段流转 Fail-Closed 支撑件（v4.6 P3-0）。
//!
//! 职责边界：
//! - `tool_awaiting_interaction` / `tool_back_to_declared` / `raise_interaction` /
//!   `complete_interaction` / `resolve_pending_interactions` 全部严格 Fail-Closed：
//!   取消 `.ok()` 吞错，写库失败响亮 `log::error!` 并向调用方传播 [`DbError`]；
//! - 在 `raise_interaction` 内部若 `interaction_requested` 已落库但随后
//!   `set_turn_phase(WaitingUser)` 失败，会尝试同步取消刚建的交互记录，防止留下
//!   幽灵审批卡；
//! - 将 `InteractionView` 构建与权限决定映射从 `session_loop.rs` 拆出（宪法 #8）。
//!
//! v4.10 P5-1:视图与处置全部是 `qaqh_ringing_v3` 形状——交互视图直接落
//! `InteractionView`,处置用 `InteractionResolution`(Approved{scope} /
//! Denied / Answered / Dismissed / Abandoned),取消走 `None`(库内 'cancelled')。

use qaqh_core_vocab::{InteractionId, PermissionGrantScope, ToolCallId, TurnId, TurnPhase};
use qaqh_ringing_v3::{
    AskQuestionView, ChoiceTone, InteractionChoiceView, InteractionDecisionKind, InteractionKind,
    InteractionResolution, InteractionView,
};
use qaqh_session::db::DbError;
use qaqh_session::owner::SessionOwner;
use qaqh_workspace::ask_user::NormalizedAsk;

use crate::ports::PermissionAnswer;

pub(crate) async fn tool_awaiting_interaction(
    owner: &SessionOwner,
    call: &str,
    interaction_id: &str,
) -> Result<(), DbError> {
    owner
        .tool_awaiting_interaction(call, interaction_id)
        .await
        .inspect_err(|error| {
            log::error!("[loop] tool_awaiting_interaction {call} failed: {error}");
        })
}

pub(crate) async fn tool_back_to_declared(
    owner: &SessionOwner,
    call_id: &str,
) -> Result<(), DbError> {
    owner
        .tool_back_to_declared(call_id)
        .await
        .inspect_err(|error| {
            log::error!("[loop] tool_back_to_declared {call_id} failed: {error}");
        })
}

/// 升起交互并切换回合阶段为 `WaitingUser`。
///
/// 若 `interaction_requested` 已落库但随后 `set_turn_phase(WaitingUser)` 失败，
/// 尽力补发一次取消以回收库内刚建的交互行，再把真实 `DbError` 返回调用方。
pub(crate) async fn raise_interaction(
    owner: &SessionOwner,
    turn: &TurnId,
    view: InteractionView,
) -> Result<(), DbError> {
    let interaction_id = view.interaction_id.clone();
    owner
        .interaction_requested(view)
        .await
        .inspect_err(|error| {
            log::error!("[loop] interaction_requested {interaction_id} failed: {error}");
        })?;
    if let Err(error) = owner
        .set_turn_phase(turn.as_str(), TurnPhase::WaitingUser)
        .await
    {
        log::error!(
            "[loop] set_turn_phase WaitingUser for {interaction_id} failed: {error}"
        );
        if let Err(cancel_error) = owner
            .interaction_resolved(interaction_id.as_str(), None)
            .await
        {
            log::error!(
                "[loop] rollback interaction_resolved {interaction_id} failed: {cancel_error}"
            );
        }
        return Err(error);
    }
    Ok(())
}

/// 结算单条交互并按需把回合阶段切回 `Running`（任一步落库失败均响亮报错上抛）。
/// `resolution = None` 表示取消/失效（库内 'cancelled' 状态）。
pub(crate) async fn complete_interaction(
    owner: &SessionOwner,
    turn: &TurnId,
    interaction_id: &InteractionId,
    resolution: Option<InteractionResolution>,
    restore_running: bool,
) -> Result<(), DbError> {
    owner
        .interaction_resolved(interaction_id.as_str(), resolution)
        .await
        .inspect_err(|error| {
            log::error!("[loop] interaction_resolved {interaction_id} failed: {error}");
        })?;
    if restore_running {
        owner
            .set_turn_phase(turn.as_str(), TurnPhase::Running)
            .await
            .inspect_err(|error| {
                log::error!(
                    "[loop] set_turn_phase Running after {interaction_id} failed: {error}"
                );
            })?;
    }
    Ok(())
}

/// 回合取消/中断时批量取消挂起交互：逐条尽力写入并在任一失败时返回首个错误，
/// 禁止静默吞错制造幽灵审批卡。
pub(crate) async fn resolve_pending_interactions(
    owner: &SessionOwner,
    pending: Vec<InteractionId>,
) -> Result<(), DbError> {
    let mut first_error: Option<DbError> = None;
    for interaction_id in pending {
        if let Err(error) = owner
            .interaction_resolved(interaction_id.as_str(), None)
            .await
        {
            log::error!(
                "[loop] resolve_pending_interactions {interaction_id} failed: {error}"
            );
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// 权限审批卡（V3 形状）：title = 工具名，body = 审批原因正文，
/// 三个结构化按钮沿用既有语义（允许本次 / 本对话默认允许 / 拒绝），
/// `permission` 携带结构化详情（严禁退化成 JSON 字符串）。
pub(crate) fn build_permission_view(
    interaction_id: &InteractionId,
    call: ToolCallId,
    turn: &TurnId,
    details: &qaqh_ringing_v3::PermissionRequestView,
) -> InteractionView {
    InteractionView {
        interaction_id: interaction_id.clone(),
        turn_id: Some(turn.clone()),
        kind: InteractionKind::Permission,
        tool_call_id: Some(call),
        title: details.tool_name.clone(),
        body: details.reason.clone(),
        options: vec![],
        choices: vec![
            InteractionChoiceView {
                decision: InteractionDecisionKind::Approved,
                label: "允许本次".into(),
                description: None,
                tone: ChoiceTone::Primary,
            },
            InteractionChoiceView {
                decision: InteractionDecisionKind::ApprovedForSession,
                label: "本对话默认允许".into(),
                description: None,
                tone: ChoiceTone::Secondary,
            },
            InteractionChoiceView {
                decision: InteractionDecisionKind::Rejected,
                label: "拒绝".into(),
                description: None,
                tone: ChoiceTone::Destructive,
            },
        ],
        questions: vec![],
        permission: Some(details.clone()),
        expires_at_ms: None,
    }
}

/// Ask 卡（V3 形状）：结构化问题列表直落 `questions`，body 是各题题干的
/// 人类可读拼接（严禁塞原始 JSON 字符串）。
pub(crate) fn build_ask_view(
    interaction_id: &InteractionId,
    call_id: &str,
    turn: &TurnId,
    ask: &NormalizedAsk,
) -> InteractionView {
    let call = ToolCallId::new(call_id.to_string())
        .expect("ask tool call id is caller-supplied non-empty text");
    InteractionView {
        interaction_id: interaction_id.clone(),
        turn_id: Some(turn.clone()),
        kind: InteractionKind::Ask,
        tool_call_id: Some(call),
        title: "ask".into(),
        body: ask
            .questions
            .iter()
            .map(|question| question.question.clone())
            .collect::<Vec<_>>()
            .join("\n"),
        options: vec![],
        choices: vec![],
        questions: ask
            .questions
            .iter()
            .map(|question| AskQuestionView {
                id: question.id.clone(),
                prompt: question.question.clone(),
                options: question.options.clone(),
                allow_free_text: question.allow_custom,
                multiple: question.multiple,
            })
            .collect(),
        permission: None,
        expires_at_ms: None,
    }
}

/// 权限应答 → V3 处置：拒绝 = `Denied{reason:"rejected"}`；批准携带生效
/// scope（与 session_loop 的 effective_scope 同口径：trust_folder 把单次
/// 凭证升格为持久授权）。
pub(crate) fn permission_decision(answer: PermissionAnswer) -> InteractionResolution {
    if !answer.approved {
        InteractionResolution::Denied {
            reason: "rejected".to_string(),
        }
    } else {
        let scope = if answer.trust_folder && answer.scope == PermissionGrantScope::Once {
            PermissionGrantScope::Persistent
        } else {
            answer.scope
        };
        InteractionResolution::Approved { scope }
    }
}
