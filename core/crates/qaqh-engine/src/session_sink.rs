#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use qaqh_protocol::{ActivityState, InputId, TurnId, TurnPhase, TurnTerminal};
use qaqh_protocol::BlockView;
use qaqh_session::db::DbError;
use qaqh_llm::model::Message;

use crate::turn_engine::DeclaredToolUse;
use crate::ports::{BoxFuture, SessionSink};
use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_loop::{SessionLoop, TurnTerminalNotice};
use crate::session_persist::{self, InterruptReason, inject_failed_tool_results};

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

    fn append_user_turn(
        &self,
        block: BlockView,
        message: Message,
        content_refs: Vec<qaqh_session::db::context_entries::ContentRefLink>,
    ) -> BoxFuture<'_, Result<(), DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move { owner.append_user_turn(block, message, content_refs).await })
    }

    fn queue_block(&self, block: BlockView) -> Result<(), DbError> {
        self.owner.queue_block(block)
    }

    fn snapshot(&self) -> BoxFuture<'_, Result<qaqh_protocol::SessionSnapshot, DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move { owner.snapshot().await })
    }

    fn load_active_context(
        &self,
    ) -> BoxFuture<'_, Result<qaqh_session::db::context_entries::ActiveContext, DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move { owner.load_active_context().await })
    }

    fn load_blob_texts(
        &self,
        hashes: Vec<String>,
    ) -> BoxFuture<'_, Result<std::collections::HashMap<String, String>, DbError>> {
        let owner = Arc::clone(&self.owner);
        Box::pin(async move {
            let mut out = std::collections::HashMap::with_capacity(hashes.len());
            for hash in hashes {
                if out.contains_key(&hash) {
                    continue;
                }
                match owner.load_content_bytes(&hash).await? {
                    Some(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => {
                            out.insert(hash, text);
                        }
                        Err(error) => {
                            log::error!("[loop] attachment blob {hash} is not valid UTF-8: {error}");
                        }
                    },
                    None => {
                        log::error!("[loop] attachment blob {hash} missing from session store");
                    }
                }
            }
            Ok(out)
        })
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
        usage: Option<qaqh_protocol::UsageInfo>,
    ) -> BoxFuture<'_, ()> {
        let owner = Arc::clone(&self.owner);
        let turn = turn_id.clone();
        let this = self;
        Box::pin(async move {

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
                let payload = qaqh_config_schema::hooks::HookPayload::Sparse {
                    source: None,
                    reason: Some(format!("{reason:?}")),
                    trigger: None,
                    agent_type: None,
                };
                hooks
                    .observe(
                        qaqh_config_schema::hooks::HookEventName::Interrupt,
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

    fn context_usage_observed(&self, turn_id: &TurnId, model: &str, usage: qaqh_protocol::UsageInfo) {
        self.owner.emit_context_usage(turn_id.as_str(), model, usage);
    }

    fn emit_activity(&self, state: ActivityState, turn_id: Option<&TurnId>) {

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

async fn observe_stop_hook(
    this: &SessionLoop,
    event: qaqh_config_schema::hooks::HookEventName,
    reason: String,
) {
    if let Some(hooks) = this.hooks_ref() {
        let cwd = this.current_cwd().to_string_lossy().to_string();
        hooks
            .observe(
                event,
                qaqh_config_schema::hooks::HookPayload::Sparse {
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
        session_id: this.session_id().to_string(),
        turn_id: turn.as_str().to_string(),
        terminal,
        error,
        trigger,
    });
}

impl SessionLoop {
    pub(crate) async fn resolve_pending_interactions(&self) -> Result<(), DbError> {
        let pending = self.broker.drain_pending(&self.engine.session_id);
        crate::session_interaction::resolve_pending_interactions(&self.owner, pending).await
    }
}
