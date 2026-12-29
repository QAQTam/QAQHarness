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
use crate::tool_job::{GrantOffer, SessionGrantTarget};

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

/// 审批卡按钮组。只供给授权引擎真能兑现的范围：硬门 / 网络 / 工作区外读取
/// 只有「允许本次 / 拒绝」，其余按被记住的对象命名（ADR-0074 决策 5、ADR-0089）。
pub(crate) fn build_permission_view(
    interaction_id: &InteractionId,
    call: ToolCallId,
    turn: &TurnId,
    details: &qaqh_protocol::PermissionRequestView,
    offer: &GrantOffer,
) -> InteractionView {
    let mut choices = vec![InteractionChoiceView {
        decision: PermissionDecisionKind::Approved,
        label: "允许本次".into(),
        description: None,
        tone: ChoiceTone::Primary,
    }];
    if !offer.trusted_dirs.is_empty() {
        choices.push(InteractionChoiceView {
            decision: PermissionDecisionKind::ApprovedForSession,
            label: "本对话允许此文件夹".into(),
            description: Some("所列工作区外目录在本对话内整目录可写".into()),
            tone: ChoiceTone::Secondary,
        });
        choices.push(InteractionChoiceView {
            decision: PermissionDecisionKind::ApprovedAlways,
            label: "始终允许此文件夹".into(),
            description: Some("所列工作区外目录记入当前工作区的信任列表，跨对话生效".into()),
            tone: ChoiceTone::Secondary,
        });
    } else if let Some(target) = offer.session {
        let (label, description) = match target {
            SessionGrantTarget::ExecCommand => {
                ("本对话允许此命令", "只记住这一条命令，其它命令仍会询问")
            }
            SessionGrantTarget::WritePaths => (
                "本对话允许此路径",
                "只记住所列的具体文件，同目录其它文件仍会询问",
            ),
            SessionGrantTarget::McpServer => (
                "本对话允许此 MCP 服务",
                "只记住此 MCP 服务，其它服务仍会询问",
            ),
        };
        choices.push(InteractionChoiceView {
            decision: PermissionDecisionKind::ApprovedForSession,
            label: label.into(),
            description: Some(description.into()),
            tone: ChoiceTone::Secondary,
        });
    }
    choices.push(InteractionChoiceView {
        decision: PermissionDecisionKind::Rejected,
        label: "拒绝".into(),
        description: None,
        tone: ChoiceTone::Destructive,
    });
    InteractionView {
        interaction_id: interaction_id.clone(),
        turn_id: Some(turn.clone()),
        kind: InteractionKind::Permission,
        tool_call_id: Some(call),
        title: details.tool_name.clone(),
        body: details.reason.clone(),
        options: vec![],
        choices,
        questions: vec![],
        permission: Some(details.clone()),
        auth: None,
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
        auth: None,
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn view(offer: &GrantOffer) -> InteractionView {
        let details = qaqh_protocol::PermissionRequestView {
            tool_name: "exec_command".into(),
            action_summary: None,
            justification: None,
            reason: "'exec_command' requires execution or network confirmation.".into(),
            paths: vec![],
            category: "exec".into(),
            level: 2,
            risk: "high".into(),
            consequence: "runs a shell command".into(),
        };
        build_permission_view(
            &InteractionId::new("int_offer").unwrap(),
            ToolCallId::new("call_offer").unwrap(),
            &TurnId::new("turn_offer").unwrap(),
            &details,
            offer,
        )
    }

    fn kinds(offer: &GrantOffer) -> Vec<PermissionDecisionKind> {
        view(offer)
            .choices
            .into_iter()
            .map(|choice| choice.decision)
            .collect()
    }

    fn labels(offer: &GrantOffer) -> Vec<String> {
        view(offer)
            .choices
            .into_iter()
            .map(|choice| choice.label)
            .collect()
    }

    #[test]
    fn hard_gate_cards_offer_once_and_reject_only() {
        assert_eq!(
            kinds(&GrantOffer::default()),
            vec![
                PermissionDecisionKind::Approved,
                PermissionDecisionKind::Rejected
            ]
        );
        assert_eq!(labels(&GrantOffer::default()), vec!["允许本次", "拒绝"]);
    }

    #[test]
    fn session_button_is_named_after_what_it_remembers() {
        let named = |target| GrantOffer {
            session: Some(target),
            trusted_dirs: Vec::new(),
        };
        assert_eq!(
            kinds(&named(SessionGrantTarget::ExecCommand)),
            vec![
                PermissionDecisionKind::Approved,
                PermissionDecisionKind::ApprovedForSession,
                PermissionDecisionKind::Rejected
            ]
        );
        assert_eq!(
            labels(&named(SessionGrantTarget::ExecCommand))[1],
            "本对话允许此命令"
        );
        assert_eq!(
            labels(&named(SessionGrantTarget::WritePaths))[1],
            "本对话允许此路径"
        );
        assert_eq!(
            labels(&named(SessionGrantTarget::McpServer))[1],
            "本对话允许此 MCP 服务"
        );
    }

    #[test]
    fn folder_trust_is_the_only_thing_always_allow_can_promise() {
        let folder = GrantOffer {
            session: Some(SessionGrantTarget::WritePaths),
            trusted_dirs: vec![std::path::PathBuf::from("/tmp/qaqh-outside")],
        };
        assert_eq!(
            kinds(&folder),
            vec![
                PermissionDecisionKind::Approved,
                PermissionDecisionKind::ApprovedForSession,
                PermissionDecisionKind::ApprovedAlways,
                PermissionDecisionKind::Rejected
            ]
        );
        assert_eq!(
            labels(&folder)[1..3],
            vec!["本对话允许此文件夹", "始终允许此文件夹"]
        );
        for target in [
            SessionGrantTarget::ExecCommand,
            SessionGrantTarget::WritePaths,
            SessionGrantTarget::McpServer,
        ] {
            let named = GrantOffer {
                session: Some(target),
                trusted_dirs: Vec::new(),
            };
            assert!(
                !kinds(&named).contains(&PermissionDecisionKind::ApprovedAlways),
                "{target:?} is not persisted by any grant, so it cannot be promised permanently"
            );
        }
    }
}
