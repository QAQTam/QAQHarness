#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use crate::interaction_ctrl::{ResumeAnswer, SuspendReceiver, wait_for_turn_cancel};
use crate::session_loop::SessionLoop;
use crate::tool_dispatch::SuspendKind;
use crate::turn_engine::LoopInput;
use crate::turn_engine::input::ContextPressure;
use crate::turn_engine::ports::Next;

impl SessionLoop {
    pub(crate) fn finish_batch_outcome(
        &self,
        round: u32,
        outcome: crate::ports::ToolBatchOutcome,
    ) -> Next {
        if let Some((code, message)) = outcome.persist_failure {
            return Next::FailTurn(code, message);
        }
        if outcome.directive == qaqh_tool_core::v2::TurnDirective::PauseForInteraction {
            let Some((interaction_id, call_id)) = outcome.suspended.clone() else {
                return Next::FailTurn(
                    "interaction_pause_invalid".to_string(),
                    "pause directive without interaction identity".to_string(),
                );
            };
            return Next::Input(LoopInput::ToolBatchSettled {
                round,
                results: Vec::new(),
                directive: outcome.directive,
                pressure: ContextPressure::Normal,
                interaction: Some((interaction_id, call_id)),
            });
        }
        {
            let mut runtime = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(runtime) = runtime.as_mut() {
                if let Some(assistant) = runtime.pending_assistant.take() {
                    runtime.messages.push(assistant);
                }
                runtime.messages.extend(outcome.model_messages);
            }
        }
        Next::Input(LoopInput::ToolBatchSettled {
            round,
            results: outcome.results,
            directive: outcome.directive,
            pressure: self.current_pressure(),
            interaction: None,
        })
    }

    pub(crate) async fn host_resume_suspended_batch(&self) -> Next {
        let round = self
            .engine
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map_or(0, |active| active.round);
        let taken = self
            .suspend_answer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some((interaction_id, answer)) = taken else {
            return Next::FailTurn(
                "interaction_resume_invalid".to_string(),
                "suspended batch without answer".to_string(),
            );
        };
        let matches = self
            .suspended_batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(|cont| cont.suspended.interaction_id == interaction_id);
        if !matches {
            return Next::FailTurn(
                "interaction_resume_invalid".to_string(),
                "answer does not match suspended interaction".to_string(),
            );
        }
        let outcome = self.resume_suspended_batch(answer).await;
        self.finish_batch_outcome(round, outcome)
    }

    pub(crate) fn spawn_suspend_waiter(
        &self,
        interaction_id: qaqh_core_vocab::InteractionId,
        _call_id: qaqh_core_vocab::ToolCallId,
    ) {
        let (receiver, cancel) = {
            let mut slot = self
                .suspended_batch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(cont) = slot.as_mut() else {
                return;
            };
            (cont.suspended.receiver.take(), cont.cancel.clone())
        };
        let Some(receiver) = receiver else {
            log::error!(
                "[loop] {} suspended interaction missing receiver",
                self.session_id()
            );
            return;
        };
        let engine = Arc::clone(&self.engine);
        let answer_slot = Arc::clone(&self.suspend_answer);
        crate::ports::spawn_task(async move {
            let mut cancel = cancel;
            let answer = match receiver {
                SuspendReceiver::Ask(rx) => {
                    let reply = tokio::select! {
                        reply = rx => reply.ok(),
                        _ = wait_for_turn_cancel(&mut cancel) => None,
                    };
                    ResumeAnswer::Ask(reply)
                }
                SuspendReceiver::Permission(rx) => {
                    let answer = tokio::select! {
                        answer = rx => answer.ok(),
                        _ = wait_for_turn_cancel(&mut cancel) => None,
                    };
                    ResumeAnswer::Permission(answer)
                }
            };
            let answered = matches!(
                &answer,
                ResumeAnswer::Ask(Some(_)) | ResumeAnswer::Permission(Some(_))
            );
            *answer_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some((interaction_id.clone(), answer));
            let effects = engine.step(LoopInput::InteractionAnswered {
                interaction_id,
                decision: if answered {
                    qaqh_core_vocab::PermissionDecisionKind::Approved
                } else {
                    qaqh_core_vocab::PermissionDecisionKind::Rejected
                },
            });
            let _ = engine.send_effects(effects);
        });
    }

    pub(crate) async fn settle_pending_suspension(&self) {
        let unanswered = self
            .suspended_batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|cont| match cont.suspended.kind {
                SuspendKind::Ask => ResumeAnswer::Ask(None),
                SuspendKind::Permission { .. } => ResumeAnswer::Permission(None),
            });
        if let Some(answer) = unanswered {
            let _outcome = self.resume_suspended_batch(answer).await;
        }
        *self.suspended_batch.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *self.suspend_answer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}
