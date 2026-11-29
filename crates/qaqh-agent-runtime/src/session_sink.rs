//! [`SessionSink`](crate::ports::SessionSink) 的会话内实现:对接 SessionOwner
//! 的落库与广播面(P5-1 owner 直产 v3::SessionEvent)。
//!
//! Fail-Closed 口径与 v4.9 完全一致:
//! - seal/收口写库失败严禁假报完成,广播 `TurnFinished(Failed)` + `Idle` 后
//!   由驱动器把回合判死(`response_persist_failed`);
//! - 终态落库返回 [`TurnTerminalResolution`],本模块单点触发 stop-hook 观察
//!   与一次终态端口通知(消除双重触发)。

use std::sync::Arc;

use qaqh_core_vocab::{ActivityState, InputId, TurnId, TurnPhase, TurnTerminal};
use qaqh_ringing_v3::BlockView;
use qaqh_session::db::DbError;
use qaqh_types::Message;

use crate::loop_sm::DeclaredToolUse;
use crate::ports::{BoxFuture, SessionSink};
use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_loop::{SessionLoop, TurnTerminalNotice};
use crate::session_persist::{self, InterruptReason, inject_failed_tool_results};

/// D1-1 §2：活动快照事件出口——`(state, turn_id)` 纯内存转发（无 IO、无
/// Actor 消息往返；qaqh-runtime 侧写 RootHandle cells 单权威，亚微秒临界区）。
pub type ActivityEmit = dyn Fn(ActivityState, Option<&TurnId>) + Send + Sync;

impl SessionSink for SessionLoop {
    fn start_turn(&self, turn_id: &TurnId, input_id: &InputId) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        let turn_id = turn_id.clone();
        let input_id = input_id.as_str().to_string();
        Box::pin(async move { owner.start_turn(turn_id.as_str(), Some(input_id)).await })
    }

    fn append_block(&self, block: BlockView) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move { owner.append_block(block).await })
    }

    fn queue_block(&self, block: BlockView) -> Result<(), DbError> {
        self.owner.queue_block(block)
    }

    fn snapshot(&self) -> BoxFuture<'_, Result<qaqh_ringing_v3::SessionSnapshot, DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move { owner.snapshot().await })
    }

    fn seal_response(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        let turn = turn.clone();
        let blocks = blocks.clone();
        let outcome = crate::provider_port::clone_outcome(outcome);
        Box::pin(async move {
            session_persist::seal_response(&owner, &turn, &blocks, &outcome).await
        })
    }

    fn seal_partial(
        &self,
        turn: &TurnId,
        blocks: &AttemptBlocks,
        outcome: &ProviderOutcome,
    ) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        let turn = turn.clone();
        let blocks = blocks.clone();
        let outcome = crate::provider_port::clone_outcome(outcome);
        Box::pin(async move {
            session_persist::seal_partial(&owner, &turn, &blocks, &outcome).await
        })
    }

    fn declare_tool_calls(
        &self,
        turn: &TurnId,
        uses: &[DeclaredToolUse],
    ) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        let turn = turn.clone();
        let uses: Vec<DeclaredToolUse> = uses.to_vec();
        Box::pin(async move {
            for use_ in &uses {
                session_persist::declare_tool_call(
                    &owner,
                    &turn,
                    use_.call_id.as_str(),
                    &use_.tool_name,
                    &use_.input,
                )
                .await?;
            }
            Ok(())
        })
    }

    fn inject_failed_tool_results<'a>(
        &'a self,
        turn: &'a TurnId,
        outcome: &'a ProviderOutcome,
        blocks: &'a AttemptBlocks,
        messages: &'a mut Vec<Message>,
    ) -> BoxFuture<'a, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        let turn = turn.clone();
        let outcome = crate::provider_port::clone_outcome(outcome);
        let blocks = blocks.clone();
        Box::pin(async move {
            inject_failed_tool_results(&owner, &turn, &outcome, &blocks, messages).await
        })
    }

    fn finish_turn(
        &self,
        turn_id: &TurnId,
        terminal: TurnTerminal,
        usage: Option<qaqh_core_vocab::UsageInfo>,
    ) -> BoxFuture<'_, ()> {
        let owner = Arc::clone(&self.owner);
        let turn = turn_id.clone();
        let this = self;
        Box::pin(async move {
            // 取消终态先清挂起交互(任一落库失败 → Fail-Closed 判死,与
            // v4.9 finish_cancelled 同构)。
            let resolution = match &terminal {
                TurnTerminal::Completed => {
                    session_persist::persist_completed(&owner, &turn, usage).await
                }
                TurnTerminal::Cancelled { .. } => {
                    let interaction_err = this.resolve_pending_interactions().await.err();
                    match interaction_err {
                        Some(error) => {
                            session_persist::persist_failed(
                                &owner,
                                &turn,
                                usage,
                                session_persist::RESPONSE_PERSIST_FAILED,
                                &session_persist::persist_failure_message(&error),
                            )
                            .await
                        }
                        None => session_persist::persist_cancelled(&owner, &turn, usage).await,
                    }
                }
                TurnTerminal::Failed { code, message } => {
                    session_persist::persist_failed(&owner, &turn, usage, code, message).await
                }
                TurnTerminal::Interrupted { .. } => {
                    session_persist::persist_interrupted(
                        &owner,
                        &turn,
                        InterruptReason::Crash,
                        None,
                    )
                    .await
                }
            };
            if let Some((event, reason)) = resolution.stop_hook {
                observe_stop_hook(&this, event, reason).await;
            }
            notify_terminal(&this, &turn, resolution.terminal, resolution.error);
        })
    }

    fn interrupt_turn(&self, turn: &TurnId, reason: InterruptReason) -> BoxFuture<'_, ()> {
        let owner = Arc::clone(&self.owner);
        let turn = turn.clone();
        let this = self;
        Box::pin(async move {
            let interaction_err = this.resolve_pending_interactions().await.err();
            let resolution =
                session_persist::persist_interrupted(&owner, &turn, reason, interaction_err).await;
            if let Some(hooks) = this.hooks_ref() {
                let cwd = this.current_cwd().to_string_lossy().to_string();
                let payload = qaqh_hooks::HookPayload::Sparse {
                    source: None,
                    reason: Some(format!("{reason:?}")),
                    trigger: None,
                    agent_type: None,
                };
                hooks
                    .observe(
                        qaqh_hooks::HookEventName::Interrupt,
                        payload,
                        &cwd,
                        Some(turn.as_str()),
                        None,
                    )
                    .await;
            }
            notify_terminal(&this, &turn, resolution.terminal, resolution.error);
        })
    }

    fn prompt_blocked(&self, reason: &str) {
        self.owner.prompt_blocked(reason);
    }

    fn turn_phase(&self, turn_id: &TurnId, phase: TurnPhase) {
        self.owner.queue_turn_phase(turn_id.as_str(), phase);
    }

    fn retry_notice(&self, attempt: u32, max_attempts: u32, delay_secs: u64, error: &str) {
        self.owner.provider_retrying(attempt, max_attempts, delay_secs, error);
    }

    fn emit_activity(&self, state: ActivityState, turn_id: Option<&TurnId>) {
        // D1-1 §2：事件驱动活动快照——转发给装配期注入的出口（None = 独立
        // 测试装配保持现语义：owner 泵自带 ActivityChanged 广播）。先克隆
        // Arc 释放读锁再调用，回调内部持 cells 写锁，不嵌套本锁。
        let out = self
            .activity_out
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(out) = out {
            out(state, turn_id);
        }
    }
}

/// ADR-0038:取消/失败终态 → StopCancelled/StopFailure 观察。
async fn observe_stop_hook(
    this: &SessionLoop,
    event: qaqh_hooks::HookEventName,
    reason: String,
) {
    if let Some(hooks) = this.hooks_ref() {
        let cwd = this.current_cwd().to_string_lossy().to_string();
        hooks
            .observe(
                event,
                qaqh_hooks::HookPayload::Sparse {
                    source: None,
                    reason: Some(reason),
                    trigger: None,
                    agent_type: None,
                },
                &cwd,
                None,
                None,
            )
            .await;
    }
}

/// ADR-0014:终态落库后通知端口。端口未注入或回合槽已换 = 静默跳过。
fn notify_terminal(this: &SessionLoop, turn: &TurnId, terminal: TurnTerminal, error: Option<String>) {
    let Some(port) = this.terminal_port_ref() else {
        return;
    };
    let trigger = this
        .runtime
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|runtime| runtime.trigger.clone());
    port(TurnTerminalNotice {
        session_id: this.session_id.clone(),
        turn_id: turn.as_str().to_string(),
        terminal,
        error,
        trigger,
    });
}


/// `finish_turn` 的取消/中断路径批量取消挂起交互(经 InteractionPort 语义,
/// 由 interaction_ctrl 提供)。
impl SessionLoop {
    pub(crate) async fn resolve_pending_interactions(&self) -> Result<(), DbError> {
        let pending = self
            .pending_interactions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect();
        crate::session_interaction::resolve_pending_interactions(&self.owner, pending).await
    }
}
