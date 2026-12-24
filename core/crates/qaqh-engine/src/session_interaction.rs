#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{InteractionId, PermissionGrantScope, ToolCallId, TurnId, TurnPhase};
use qaqh_protocol::{
    AskQuestionView, ChoiceTone, InteractionChoiceView, PermissionDecisionKind, InteractionKind,
    InteractionResolution, InteractionView,
};
use qaqh_session::db::DbError;
use qaqh_session::owner::SessionOwner;
use qaqh_tools::workspace::ask_user::NormalizedAsk;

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

pub(crate) fn build_permission_view(
    interaction_id: &InteractionId,
    call: ToolCallId,
    turn: &TurnId,
    details: &qaqh_protocol::PermissionRequestView,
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
                decision: PermissionDecisionKind::Approved,
                label: "允许本次".into(),
                description: None,
                tone: ChoiceTone::Primary,
            },
            InteractionChoiceView {
                decision: PermissionDecisionKind::ApprovedForSession,
                label: "本对话默认允许".into(),
                description: None,
                tone: ChoiceTone::Secondary,
            },
            InteractionChoiceView {
                decision: PermissionDecisionKind::ApprovedAlways,
                label: "始终允许".into(),
                description: Some("仅限当前工作区/目标目录，不全局放开".into()),
                tone: ChoiceTone::Secondary,
            },
            InteractionChoiceView {
                decision: PermissionDecisionKind::Rejected,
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
