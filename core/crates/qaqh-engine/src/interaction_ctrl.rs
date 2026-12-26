#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{InteractionId, TurnId};
use qaqh_protocol::PermissionRequestView;
use qaqh_protocol::InteractionResolution;
use qaqh_session::db::DbError;
use tokio::sync::{oneshot, watch};

use crate::ports::{AskReply, PermissionAnswer};
use crate::session_loop::SessionLoop;
use crate::tool_dispatch::{settle_cancelled, settle_failed, settle_finished_text};
use crate::tool_job::GrantOffer;

pub(crate) enum ResumeAnswer {
    Ask(Option<AskReply>),
    Permission(Option<PermissionAnswer>),
}

pub(crate) enum SuspendReceiver {
    Ask(oneshot::Receiver<AskReply>),
    Permission(oneshot::Receiver<PermissionAnswer>),
}

pub(crate) enum AskRaise {
    Suspended {
        interaction_id: InteractionId,
        receiver: oneshot::Receiver<AskReply>,
    },
    Rejected(String),
}

fn clear_permission_slot(this: &SessionLoop, call_id: &str, interaction_id: &InteractionId) {
    let _ = this.broker.take_permission(&this.engine.session_id, call_id);
    this.broker.drop_interaction(&this.engine.session_id, interaction_id);
}

fn clear_ask_slot(this: &SessionLoop, interaction_id: &InteractionId) {
    let _ = this.broker.take_ask(&this.engine.session_id, interaction_id.as_str());
    this.broker.drop_interaction(&this.engine.session_id, interaction_id);
}

#[cfg(test)]
pub(crate) fn pending_slot_counts(this: &SessionLoop) -> (usize, usize, usize) {
    this.broker.slot_counts(&this.engine.session_id)
}

pub(crate) async fn wait_for_turn_cancel(cancel: &mut watch::Receiver<bool>) {
    while !*cancel.borrow() {
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

fn normalize_ask_args(
    input: &serde_json::Value,
) -> Result<
    qaqh_tools::workspace::ask_user::NormalizedAsk,
    qaqh_tools::workspace::ask_user::AskUserError,
> {
    qaqh_tools::workspace::ask_user::normalize_ask_user(&qaqh_tool_core::v2::strip_description(input))
}

fn dismiss_outcome(
    reply: Option<&AskReply>,
) -> (&'static str, qaqh_tool_core::ToolCancellationReason) {
    if matches!(reply, Some(AskReply::Dismissed)) {
        (
            "用户已跳过本次提问（未作答）",
            qaqh_tool_core::ToolCancellationReason::InteractionDismissed,
        )
    } else {
        (
            "cancelled",
            qaqh_tool_core::ToolCancellationReason::TurnCancel,
        )
    }
}

impl SessionLoop {
    pub(crate) async fn raise_ask(
        &self,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
    ) -> Result<AskRaise, DbError> {
        let ask = match normalize_ask_args(input) {
            Ok(ask) => ask,
            Err(error) => {
                settle_failed(self, call_id, "ask", Some(input.to_string()), error.code, &error.message);
                return Ok(AskRaise::Rejected(error.message));
            }
        };
        let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
            .expect("interaction id is loop-generated");
        let (tx, rx) = oneshot::channel();
        self.broker
            .register_ask(&self.engine.session_id, &interaction_id, tx);
        let view = crate::session_interaction::build_ask_view(&interaction_id, call_id, turn, &ask);
        if let Err(error) = crate::session_interaction::raise_interaction(&self.owner, turn, view).await {
            clear_ask_slot(self, &interaction_id);
            return Err(error);
        }
        Ok(AskRaise::Suspended { interaction_id, receiver: rx })
    }

    pub(crate) async fn finish_ask(
        &self,
        turn: &TurnId,
        call_id: &str,
        interaction_id: &InteractionId,
        reply: Option<AskReply>,
        cancel_rx: &watch::Receiver<bool>,
    ) -> Result<(bool, String), DbError> {
        clear_ask_slot(self, interaction_id);
        let Some(AskReply::Answers(answers)) = reply else {
            let turn_cancelled = *cancel_rx.borrow();
            let resolution = matches!(reply, Some(AskReply::Dismissed))
                .then(|| InteractionResolution::Dismissed);
            let (text, reason) = dismiss_outcome(reply.as_ref());
            crate::session_interaction::complete_interaction(
                &self.owner,
                turn,
                interaction_id,
                resolution,
                !turn_cancelled && !self.waiting_user(),
            )
            .await?;
            settle_cancelled(self, call_id, "ask", None, reason);
            return Ok((false, text.into()));
        };
        let text = answers
            .iter()
            .map(|(question, items)| {
                let rendered = if items.len() == 1 {
                    items[0].clone()
                } else {
                    serde_json::to_string(items).unwrap_or_else(|_| items.join(", "))
                };
                format!("{question}: {rendered}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        crate::session_interaction::complete_interaction(
            &self.owner,
            turn,
            interaction_id,
            Some(InteractionResolution::Answered {
                answers: answers
                    .iter()
                    .map(|(question_id, items)| qaqh_protocol::AskAnswer {
                        question_id: question_id.clone(),
                        answers: items.clone(),
                    })
                    .collect(),
            }),
            !self.waiting_user(),
        )
        .await?;
        settle_finished_text(self, call_id, "ask", &text);
        Ok((true, text))
    }

    pub(crate) async fn raise_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        details: &PermissionRequestView,
        offer: &GrantOffer,
    ) -> Result<(InteractionId, oneshot::Receiver<PermissionAnswer>), DbError> {
        let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
            .expect("interaction id is loop-generated");

        crate::session_interaction::tool_awaiting_interaction(&self.owner, call_id, interaction_id.as_str())
            .await?;
        self.register_and_raise_permission(turn, call_id, interaction_id, details, offer)
            .await
    }

    #[cfg(feature = "ptc")]
    pub(crate) async fn raise_ptc_permission(
        &self,
        turn: &TurnId,
        sub_call_id: &str,
        details: &PermissionRequestView,
        offer: &GrantOffer,
    ) -> Result<(InteractionId, oneshot::Receiver<PermissionAnswer>), DbError> {
        let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
            .expect("interaction id is loop-generated");
        self.register_and_raise_permission(turn, sub_call_id, interaction_id, details, offer)
            .await
    }

    async fn register_and_raise_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        interaction_id: InteractionId,
        details: &PermissionRequestView,
        offer: &GrantOffer,
    ) -> Result<(InteractionId, oneshot::Receiver<PermissionAnswer>), DbError> {
        let (tx, rx) = oneshot::channel();
        self.broker
            .register_permission(&self.engine.session_id, &interaction_id, call_id, tx);
        let call = qaqh_protocol::ToolCallId::new(call_id.to_string())
            .expect("tool call id is provider-supplied non-empty text");
        let view = crate::session_interaction::build_permission_view(
            &interaction_id,
            call,
            turn,
            details,
            offer,
        );
        if let Err(error) = crate::session_interaction::raise_interaction(&self.owner, turn, view).await {
            clear_permission_slot(self, call_id, &interaction_id);
            return Err(error);
        }
        Ok((interaction_id, rx))
    }

    pub(crate) async fn finish_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        interaction_id: &InteractionId,
        answer: Option<PermissionAnswer>,
        cancel_rx: &watch::Receiver<bool>,
    ) -> Result<Option<(InteractionId, PermissionAnswer)>, DbError> {
        clear_permission_slot(self, call_id, interaction_id);
        let Some(answer) = answer else {
            let _ = cancel_rx;
            crate::session_interaction::complete_interaction(
                &self.owner,
                turn,
                interaction_id,
                None,
                false,
            )
            .await?;
            return Ok(None);
        };
        crate::session_interaction::complete_interaction(
            &self.owner,
            turn,
            interaction_id,
            Some(crate::session_interaction::permission_decision(answer)),
            !self.waiting_user(),
        )
        .await?;
        Ok(Some((interaction_id.clone(), answer)))
    }

    pub(crate) async fn observe_permission_denied(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
        turn: &TurnId,
        call_id: &str,
        reason: &str,
    ) {
        let Some(hooks) = self.hooks_ref() else {
            return;
        };
        let cwd = self.current_cwd().to_string_lossy().to_string();
        hooks
            .observe(
                qaqh_config_schema::hooks::HookEventName::PermissionDenied,
                qaqh_config_schema::hooks::HookPayload::ToolUse {
                    tool_name: tool_name.to_string(),
                    tool_input: input.clone(),
                    tool_output: Some(reason.to_string()),
                },
                &cwd,
                Some(turn.as_str()),
                Some(call_id),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_ASK: &str =
        "ASK v1\nQuestion: Choose A or B?\nOptions:\n- A\n- B\nAllow custom: no";

    #[test]
    fn normalize_ask_args_strips_description_and_rejects_unknown_fields() {
        let with_description = serde_json::json!({
            "input": VALID_ASK,
            "description": "询问部署方案",
        });
        let ask = normalize_ask_args(&with_description)
            .expect("description must be accepted and stripped");
        assert_eq!(ask.questions.len(), 1);
        assert_eq!(ask.questions[0].question, "Choose A or B?");

        let with_extra = serde_json::json!({
            "input": VALID_ASK,
            "description": "询问部署方案",
            "extra": true,
        });
        assert_eq!(
            normalize_ask_args(&with_extra).unwrap_err().code,
            "ask_input_fields_invalid"
        );
    }

    #[test]
    fn dismiss_outcome_distinguishes_user_skip_from_turn_cancel() {
        let (dismiss_text, dismiss_reason) = dismiss_outcome(Some(&AskReply::Dismissed));
        assert_eq!(dismiss_text, "用户已跳过本次提问（未作答）");
        assert_eq!(
            dismiss_reason,
            qaqh_tool_core::ToolCancellationReason::InteractionDismissed
        );

        let (cancel_text, cancel_reason) = dismiss_outcome(None);
        assert_eq!(cancel_text, "cancelled");
        assert_eq!(
            cancel_reason,
            qaqh_tool_core::ToolCancellationReason::TurnCancel
        );
    }
}
