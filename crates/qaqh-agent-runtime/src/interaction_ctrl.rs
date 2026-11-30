//! 权限/Ask 交互控制（自 `session_loop.rs` 拆出,v4.6 P3-0 Fail-Closed 口径）。
//!
//! 职责边界:
//! - 权限与 ask 的应答槽(oneshot)登记、升起、等待、清理;
//! - 挂起交互台账(回合取消/中断时统一取消,严禁幽灵审批卡);
//! - 状态机 `AwaitingInteraction` 阶段的进入/退出由本模块在升起/收口点驱动;
//! - [`InteractionPort`](crate::ports::InteractionPort) 的会话内实现落在本
//!   类型上,工具执行器经 trait 视图调用。

use qaqh_core_vocab::{ActivityState, InteractionId, ToolCallId, TurnId};
use qaqh_ringing_v3::PermissionRequestView;
use qaqh_ringing_v3::InteractionResolution;
use qaqh_session::db::DbError;
use tokio::sync::{oneshot, watch};

use crate::ports::{AskReply, BoxFuture, InteractionPort, PermissionAnswer, SessionSink};
use crate::session_loop::SessionLoop;
use crate::tool_dispatch::{settle_cancelled, settle_failed, settle_finished_text};

/// 交互面共同收口:清槽 + 退出 AwaitingInteraction 阶段。
fn clear_permission_slot(this: &SessionLoop, call_id: &str, interaction_id: &InteractionId) {
    this.permissions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(call_id);
    this.pending_interactions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .retain(|pending| pending != interaction_id);
    this.exit_awaiting_phase();
}

fn clear_ask_slot(this: &SessionLoop, interaction_id: &InteractionId) {
    this.asks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(interaction_id.as_str());
    this.pending_interactions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .retain(|pending| pending != interaction_id);
    this.exit_awaiting_phase();
}

#[cfg(test)]
pub(crate) fn pending_slot_counts(this: &SessionLoop) -> (usize, usize, usize) {
    (
        this.permissions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        this.asks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        this.pending_interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
    )
}

/// 回合取消 watch 的等待助手(取消即返回)。
pub(crate) async fn wait_for_turn_cancel(cancel: &mut watch::Receiver<bool>) {
    while !*cancel.borrow() {
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

impl SessionLoop {
    /// 状态机阶段助手:进入 AwaitingInteraction。
    pub(crate) fn enter_awaiting_phase(
        &self,
        interaction_id: InteractionId,
        call_id: ToolCallId,
    ) {
        let turn_id = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.enter_awaiting_interaction(interaction_id, call_id);
            sm.active_turn.as_ref().map(|active| active.turn_id.clone())
        };
        // D1-1 §2.3:交互等待(ask 卡 / 权限审批)同步进活动快照。
        self.emit_activity(ActivityState::WaitingUser, turn_id.as_ref());
    }

    /// 状态机阶段助手:交互收口,回到工具批次执行态。
    pub(crate) fn exit_awaiting_phase(&self) {
        let (turn_id, resumed) = {
            let mut sm = self.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.exit_awaiting_interaction();
            // D1-1 §2.3:取消竞态下不回发 Running(Cancelling 已由 reducer 发射,
            // 终态 Idle 由 finish_turn 承接);正常恢复才发 Running。
            let cancel_requested = sm
                .active_turn
                .as_ref()
                .is_some_and(|active| active.cancel_requested);
            let turn_id = sm.active_turn.as_ref().map(|active| active.turn_id.clone());
            (turn_id, !cancel_requested)
        };
        if resumed {
            self.emit_activity(ActivityState::Running, turn_id.as_ref());
        }
    }

    /// 权限交互:登记 oneshot、升起交互、等待应答。Ok(None) = 回合取消。
    pub(crate) async fn request_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        details: &PermissionRequestView,
        cancel_rx: &watch::Receiver<bool>,
    ) -> Result<Option<(InteractionId, PermissionAnswer)>, DbError> {
        let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
            .expect("interaction id is loop-generated");
        // 等待迁移实时可见且快照一致(E07):awaiting_interaction 落库,owner 泵定序。
        crate::session_interaction::tool_awaiting_interaction(&self.owner, call_id, interaction_id.as_str())
            .await?;
        let (tx, rx) = oneshot::channel();
        {
            self.permissions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(call_id.to_string(), tx);
            self.pending_interactions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(interaction_id.clone());
        }
        self.enter_awaiting_phase(
            interaction_id.clone(),
            ToolCallId::new(call_id.to_string())
                .expect("tool call id is provider-supplied non-empty text"),
        );
        let call = ToolCallId::new(call_id.to_string())
            .expect("tool call id is provider-supplied non-empty text");
        let view = crate::session_interaction::build_permission_view(&interaction_id, call, turn, details);
        if let Err(error) = crate::session_interaction::raise_interaction(&self.owner, turn, view).await {
            clear_permission_slot(self, call_id, &interaction_id);
            return Err(error);
        }
        let mut cancel_rx = cancel_rx.clone();
        let answer = tokio::select! {
            answer = rx => answer.ok(),
            _ = wait_for_turn_cancel(&mut cancel_rx) => None,
        };
        clear_permission_slot(self, call_id, &interaction_id);
        let Some(answer) = answer else {
            crate::session_interaction::complete_interaction(
                &self.owner,
                turn,
                &interaction_id,
                None,
                false,
            )
            .await?;
            return Ok(None);
        };
        crate::session_interaction::complete_interaction(
            &self.owner,
            turn,
            &interaction_id,
            Some(crate::session_interaction::permission_decision(answer)),
            !self.waiting_user(),
        )
        .await?;
        Ok(Some((interaction_id, answer)))
    }

    /// ask 交互:问题即请求,答案即工具结果。
    pub(crate) async fn run_ask(
        &self,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        cancel_rx: &watch::Receiver<bool>,
    ) -> Result<(bool, String), DbError> {
        let ask = match qaqh_workspace::ask_user::normalize_ask_user(input) {
            Ok(ask) => ask,
            Err(error) => {
                settle_failed(self, call_id, "ask", Some(input.to_string()), error.code, &error.message);
                return Ok((false, error.message));
            }
        };
        let interaction_id = InteractionId::new(format!("int_{}", ulid::Ulid::generate()))
            .expect("interaction id is loop-generated");
        let (tx, rx) = oneshot::channel();
        {
            self.asks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(interaction_id.as_str().to_string(), tx);
            self.pending_interactions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(interaction_id.clone());
        }
        self.enter_awaiting_phase(
            interaction_id.clone(),
            ToolCallId::new(call_id.to_string())
                .expect("ask tool call id is caller-supplied non-empty text"),
        );
        let view = crate::session_interaction::build_ask_view(&interaction_id, call_id, turn, &ask);
        if let Err(error) = crate::session_interaction::raise_interaction(&self.owner, turn, view).await {
            clear_ask_slot(self, &interaction_id);
            return Err(error);
        }
        let mut cancel_rx = cancel_rx.clone();
        let reply = tokio::select! {
            reply = rx => reply.ok(),
            _ = wait_for_turn_cancel(&mut cancel_rx) => None,
        };
        clear_ask_slot(self, &interaction_id);
        let Some(AskReply::Answers(answers)) = reply else {
            let turn_cancelled = *cancel_rx.borrow();
            let resolution = matches!(reply, Some(AskReply::Dismissed))
                .then(|| InteractionResolution::Dismissed);
            let reason = if resolution.is_some() {
                qaqh_types::ToolCancellationReason::InteractionDismissed
            } else {
                qaqh_types::ToolCancellationReason::TurnCancel
            };
            crate::session_interaction::complete_interaction(
                &self.owner,
                turn,
                &interaction_id,
                resolution,
                !turn_cancelled && !self.waiting_user(),
            )
            .await?;
            settle_cancelled(self, call_id, "ask", None, reason);
            return Ok((false, "cancelled".into()));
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
            &interaction_id,
            Some(InteractionResolution::Answered {
                answers: answers
                    .iter()
                    .map(|(question_id, items)| qaqh_ringing_v3::AskAnswer {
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

    /// ADR-0038 PermissionDenied 观察事件(拒绝面统一收口:hook deny /
    /// 策略 deny / 用户拒绝)。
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
                qaqh_hooks::HookEventName::PermissionDenied,
                qaqh_hooks::HookPayload::ToolUse {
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

/// [`InteractionPort`] 会话内实现:工具执行器与驱动器经 trait 视图调用。
impl InteractionPort for SessionLoop {
    fn request_permission(
        &self,
        turn: &TurnId,
        call_id: &str,
        details: &PermissionRequestView,
        cancel: &watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<Option<(InteractionId, PermissionAnswer)>, DbError>> {
        let turn = turn.clone();
        let call_id = call_id.to_string();
        let details = details.clone();
        let cancel = cancel.clone();
        Box::pin(async move {
            SessionLoop::request_permission(self, &turn, &call_id, &details, &cancel).await
        })
    }

    fn run_ask(
        &self,
        turn: &TurnId,
        call_id: &str,
        input: &serde_json::Value,
        cancel: &watch::Receiver<bool>,
    ) -> BoxFuture<'_, Result<(bool, String), DbError>> {
        let turn = turn.clone();
        let call_id = call_id.to_string();
        let input = input.clone();
        let cancel = cancel.clone();
        Box::pin(async move { SessionLoop::run_ask(self, &turn, &call_id, &input, &cancel).await })
    }

    fn resolve_pending_interactions(
        &self,
        _turn: &TurnId,
    ) -> BoxFuture<'_, Result<(), DbError>> {
        Box::pin(SessionLoop::resolve_pending_interactions(self))
    }
}
