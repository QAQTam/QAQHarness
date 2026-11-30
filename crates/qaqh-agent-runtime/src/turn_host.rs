
use std::sync::Arc;

use qaqh_core_vocab::{ActivityState, BlockId, ContentRef, InputId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_ringing_v3::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};

use crate::loop_provider::push_user_message;
use crate::ports::{BoxFuture, SessionSink};
use crate::context_manager::{
    assemble_messages_with_opaque, fold_tool_results, hook_context_messages, pressure_reminder,
    pressure_threshold_pct, system_prompt_message,
};
use crate::session_loop::SessionLoop;
use crate::session_persist::{RESPONSE_PERSIST_FAILED, persist_failure_message};
use crate::turn_engine::driver::drain_next;
use crate::turn_engine::input::DeclaredToolUse;
use crate::turn_engine::ports::{Next, TurnEnginePorts};
use crate::turn_runtime::TurnRuntime;
use crate::turn_engine::{LoopEffect, LoopInput};

impl SessionLoop {
    async fn host_start_turn(&self, turn_id: &TurnId, input_id: &InputId) -> Next {
        let sink: &dyn SessionSink = self;
        if self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none() {
            *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some(TurnRuntime::new(None));
        }
        let pending = self
            .engine
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map(|active| active.pending_input.clone());
        let Some(queued) = pending else {
            return Next::None;
        };

        let mut hook_context: Vec<String> = Vec::new();
        if let Some(hooks) = self.hooks_ref() {
            let typed = queued.subagent_terminal.is_none() && !queued.as_system;
            let cwd_str = self.current_cwd().to_string_lossy().to_string();
            let gate = hooks.prompt_gate(&queued.text, typed, &cwd_str).await;
            if let Some(block) = gate.block {
                sink.prompt_blocked(&format!("{}: {}", block.source, block.reason));
                return Next::Abort;
            }
            hook_context = gate.additional_context;
        }
        if let Err(error) = sink.start_turn(turn_id, input_id).await {
            log::error!("[loop] {} start turn failed: {error}", self.session_id());
            return Next::Abort;
        }
        if let Err(error) = sink.append_block(crate::session_input::owner_input_block(turn_id, &queued)).await {
            log::error!("[loop] {} append input failed: {error}", self.session_id());
            sink.interrupt_turn(turn_id, crate::session_persist::InterruptReason::Crash).await;
            return Next::Abort;
        }

        let widget_context = queued.widget_context.clone();

        let snapshot = match sink.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                log::error!("[loop] {} context assembly failed: {error}", self.session_id());
                return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
            }
        };
        let opaque_map = match sink.load_opaque_items().await {
            Ok(map) => map,
            Err(error) => {
                log::error!(
                    "[loop] {} opaque items assembly failed: {error}",
                    self.session_id()
                );
                return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
            }
        };
        let mut messages =
            assemble_messages_with_opaque(&self.session_id(), &snapshot, &opaque_map);

        let carried = self.last_context();
        if carried.is_some() {
            self.engine.observe_occupancy(carried);
        }
        let cwd = self.effective_workspace();
        let spec = self.current_spec();
        messages.insert(
            0,
            system_prompt_message(&spec, &cwd, &self.session_id(), &self.port.prompt_routing_entries()),
        );
        messages.extend(hook_context_messages(&hook_context));
        {
            let mut runtime = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(runtime) = runtime.as_mut() {
                runtime.messages = messages;
                runtime.hook_context = Vec::new();
                if let Some(widget) = widget_context {
                    runtime.widget_contexts.push(widget);
                }
            }
        }
        Next::Input(LoopInput::TurnStarted {
            turn_id: turn_id.clone(),
            input_id: input_id.clone(),
            pressure: self.current_pressure(),
        })
    }

    fn current_pressure(&self) -> crate::turn_engine::input::ContextPressure {
        let sm = self.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (context, threshold, folded) = sm.active_turn.as_ref().map_or(
            (None, 0.0, false),
            |active| {
                (
                    active.context.clone(),
                    active.turn_config.auto_compact_threshold,
                    active.folded_this_turn,
                )
            },
        );
        crate::context_manager::context_pressure(context.as_ref(), threshold, folded)
    }

    async fn host_call_provider(&self, turn_id: &TurnId, round: u32) -> Next {
        crate::loop_provider::provider_phase(self, turn_id, round).await
    }

    async fn host_execute_tool_batch(&self, turn_id: &TurnId, uses: Vec<DeclaredToolUse>) -> Next {
        if uses.is_empty()
            && self
                .suspended_batch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_some()
        {
            return self.host_resume_suspended_batch().await;
        }
        let sink: &dyn SessionSink = self;
        let round = self
            .engine
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active_turn
            .as_ref()
            .map_or(0, |active| active.round);

        let mut denials: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut asks: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut rewrites: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::new();
        let hook_cwd = self.current_cwd().to_string_lossy().to_string();
        if let Some(hooks) = self.hooks_ref() {
            for use_ in &uses {
                if self.port.capabilities(&use_.tool_name).bypass_permission_and_hooks {
                    continue;
                }
                if let Some(gate) = hooks
                    .pre_tool_use_gate(&use_.tool_name, use_.input.clone(), &hook_cwd)
                    .await
                {
                    if let Some(denial) = gate.denial {
                        denials.insert(
                            use_.call_id.as_str().to_string(),
                            format!("{}: {}", denial.source, denial.reason),
                        );
                    }
                    if let Some(reason) = gate.ask_reason {
                        asks.insert(use_.call_id.as_str().to_string(), reason);
                    }
                    if let Some(updated) = gate.updated_input {
                        rewrites.insert(use_.call_id.as_str().to_string(), updated);
                    }
                }
            }
        }
        let effective_uses: Vec<DeclaredToolUse> = uses
            .into_iter()
            .map(|mut use_| {
                if let Some(updated) = rewrites.get(use_.call_id.as_str()) {
                    use_.input = updated.clone();
                }
                use_
            })
            .collect();
        let pending_opaque: Vec<serde_json::Value> = {
            let runtime = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            runtime
                .as_ref()
                .and_then(|rt| rt.pending_assistant.as_ref())
                .filter(|assistant| {
                    !assistant.content.iter().any(|block| {
                        matches!(
                            block,
                            qaqh_types::ContentBlock::Text { text } if !text.is_empty()
                        ) || matches!(
                            block,
                            qaqh_types::ContentBlock::Reasoning { reasoning, .. } if !reasoning.is_empty()
                        )
                    })
                })
                .map(|assistant| {
                    assistant
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            qaqh_types::ContentBlock::ResponseOutputItem { item } => Some(item.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        if let Err(error) = sink
            .declare_tool_calls(turn_id, &effective_uses, &pending_opaque)
            .await
        {
            return Next::FailTurn(
                RESPONSE_PERSIST_FAILED.to_string(),
                persist_failure_message(&error),
            );
        }
        let cancel_rx = {
            let runtime = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match runtime.as_ref() {
                Some(runtime) => runtime.cancel.subscribe(),
                None => return Next::None,
            }
        };
        let executor: &dyn crate::ports::ToolExecutor = self;
        let batch = crate::ports::ToolBatch {
            turn_id: turn_id.clone(),
            round,
            uses: effective_uses,
            cancel: cancel_rx,
            hook: crate::ports::HookDirectives {
                denials,
                asks,
                cwd: hook_cwd,
            },
        };
        let outcome = executor.execute_batch(batch).await;
        self.finish_batch_outcome(round, outcome)
    }

    fn finish_batch_outcome(&self, round: u32, outcome: crate::ports::ToolBatchOutcome) -> Next {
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
            self.spawn_suspend_waiter(interaction_id.clone(), call_id.clone());
            return Next::Input(LoopInput::ToolBatchSettled {
                round,
                results: Vec::new(),
                directive: outcome.directive,
                pressure: crate::turn_engine::input::ContextPressure::Normal,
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

    async fn host_resume_suspended_batch(&self) -> Next {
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

    fn spawn_suspend_waiter(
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
                crate::interaction_ctrl::SuspendReceiver::Ask(rx) => {
                    let reply = tokio::select! {
                        reply = rx => reply.ok(),
                        _ = crate::interaction_ctrl::wait_for_turn_cancel(&mut cancel) => None,
                    };
                    crate::interaction_ctrl::ResumeAnswer::Ask(reply)
                }
                crate::interaction_ctrl::SuspendReceiver::Permission(rx) => {
                    let answer = tokio::select! {
                        answer = rx => answer.ok(),
                        _ = crate::interaction_ctrl::wait_for_turn_cancel(&mut cancel) => None,
                    };
                    crate::interaction_ctrl::ResumeAnswer::Permission(answer)
                }
            };
            let answered = matches!(
                &answer,
                crate::interaction_ctrl::ResumeAnswer::Ask(Some(_))
                    | crate::interaction_ctrl::ResumeAnswer::Permission(Some(_))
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

    async fn host_fold_model_tool_outputs(&self, turn_id: &TurnId) {
        let sink: &dyn SessionSink = self;
        let (context, threshold_pct) = {
            let sm = self.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let (context, threshold) = sm.active_turn.as_ref().map_or((None, 0.0), |active| {
                (active.context.clone(), active.turn_config.auto_compact_threshold)
            });
            (context, pressure_threshold_pct(threshold).unwrap_or(100))
        };
        let Some(context) = context else {
            return;
        };
        let folded = {
            let mut runtime = self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match runtime.as_mut() {
                Some(runtime) => fold_tool_results(&mut runtime.messages),
                None => return,
            }
        };
        let text = pressure_reminder(folded, context, threshold_pct);

        let block = BlockView {
            block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
                .expect("block id is kernel-generated ulid text"),
            turn_id: Some(turn_id.clone()),
            ord: 0,
            kind: BlockKind::User,
            content: ContentRef::Inline { text: text.clone() },
            tool_call_id: None,
            created_at_ms: crate::session_input::unix_now_ms().max(0) as u64,
            actor: Some(BlockActor::Api),
            purpose: Some(V3InputPurpose::Interject),
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        };
        if let Err(error) = sink.append_block(block).await {
            log::error!("[loop] {} watchdog input persist failed: {error}", self.session_id());
        }
        push_user_message(self, turn_id, text, None).await;
    }

    async fn host_finish_turn(&self, turn_id: &TurnId, terminal: TurnTerminal, usage: Option<UsageInfo>) {
        // 回合在挂起等待交互期间走向终态（取消/失败）：必须先按未应答收口交互
        // （complete_interaction + settle_cancelled）并清扫剩余批次，再清槽；
        // 否则 interaction 永远 pending、工具卡停在 AwaitingInteraction。
        let unanswered = self
            .suspended_batch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(|cont| match cont.suspended.kind {
                crate::tool_dispatch::SuspendKind::Ask => {
                    crate::interaction_ctrl::ResumeAnswer::Ask(None)
                }
                crate::tool_dispatch::SuspendKind::Permission { .. } => {
                    crate::interaction_ctrl::ResumeAnswer::Permission(None)
                }
            });
        if let Some(answer) = unanswered {
            // 终态已定，批次 outcome 不再驱动树干；持久化失败已在批次内部落日志。
            let _outcome = self.resume_suspended_batch(answer).await;
        }
        *self.suspended_batch.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *self.suspend_answer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let sink: &dyn SessionSink = self;
        let side = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
            .and_then(|runtime| runtime.side_usage.take());
        let mut merged = usage;
        if let Some(side) = side {
            crate::turn_engine::reducer::add_usage(&mut merged, Some(side));
        }

        let terminal = match terminal {
            TurnTerminal::Failed { code, message } => {
                let reason = self
                    .runtime
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_mut()
                    .and_then(|runtime| runtime.incomplete_reason.take());
                match reason {
                    Some(reason) if code == "provider_incomplete" => TurnTerminal::Failed {
                        code,
                        message: reason,
                    },
                    _ => TurnTerminal::Failed { code, message },
                }
            }
            other => other,
        };
        sink.finish_turn(turn_id, terminal, merged).await;
        if self.engine.clear_active(turn_id) {
            self.engine.draining.store(true, std::sync::atomic::Ordering::Release);
        }
        *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.engine.touch_activity();
    }

    async fn host_fail_turn(&self, turn_id: &TurnId, code: &str, message: &str) {
        self.host_finish_turn(
            turn_id,
            TurnTerminal::Failed {
                code: code.to_string(),
                message: message.to_string(),
            },
            None,
        )
        .await;
        Box::pin(drain_next(&self.engine, self)).await;
    }

    fn host_abort_pending_start(&self) {
        if self.engine.queued_inputs() > 0 {
            self.engine.draining.store(true, std::sync::atomic::Ordering::Release);
        }
        self.engine.abort_pending_start();
        *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    fn host_start_next_queued_turn(&self) -> Vec<LoopEffect> {
        let Some(mut queued) = self.engine.pop_queued_input() else {
            self.engine.draining.store(false, std::sync::atomic::Ordering::Release);
            return Vec::new();
        };

        if matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::QueueOnly) {
            queued.purpose = qaqh_ringing_v3::InputPurpose::TriggerTurn;
        }
        if self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none() {
            let trigger = if queued.subagent_terminal.is_none() {
                queued.inter_agent.clone()
            } else {
                None
            };
            let runtime = TurnRuntime::new(trigger);
            *self.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
        }
        self.engine.touch_activity();
        let effects = self.engine.step(LoopInput::SendInput(queued));
        self.engine.draining.store(false, std::sync::atomic::Ordering::Release);
        effects
    }
}

impl TurnEnginePorts for SessionLoop {
    fn session_id(&self) -> &str {
        SessionLoop::session_id(self)
    }

    fn emit_activity(&self, state: ActivityState, turn_id: Option<&TurnId>) {
        let sink: &dyn SessionSink = self;
        sink.emit_activity(state, turn_id);
    }

    fn request_interaction(
        &self,
        _interaction_id: qaqh_core_vocab::InteractionId,
        _call_id: qaqh_core_vocab::ToolCallId,
    ) {
        let turn_id = self.engine.active_turn_id();
        let sink: &dyn SessionSink = self;
        sink.emit_activity(ActivityState::WaitingUser, turn_id.as_ref());
    }

    fn turn_phase(&self, turn_id: &TurnId, phase: TurnPhase) {
        let sink: &dyn SessionSink = self;
        sink.turn_phase(turn_id, phase);
    }

    fn start_turn<'a>(&'a self, turn_id: &'a TurnId, input_id: &'a InputId) -> BoxFuture<'a, Next> {
        Box::pin(self.host_start_turn(turn_id, input_id))
    }

    fn call_provider<'a>(&'a self, turn_id: &'a TurnId, round: u32) -> BoxFuture<'a, Next> {
        Box::pin(self.host_call_provider(turn_id, round))
    }

    fn execute_tool_batch<'a>(&'a self, turn_id: &'a TurnId, uses: Vec<DeclaredToolUse>) -> BoxFuture<'a, Next> {
        Box::pin(self.host_execute_tool_batch(turn_id, uses))
    }

    fn fold_model_tool_outputs<'a>(&'a self, turn_id: &'a TurnId) -> BoxFuture<'a, ()> {
        Box::pin(self.host_fold_model_tool_outputs(turn_id))
    }

    fn finish_turn<'a>(&'a self, turn_id: &'a TurnId, terminal: TurnTerminal, usage: Option<UsageInfo>) -> BoxFuture<'a, ()> {
        Box::pin(self.host_finish_turn(turn_id, terminal, usage))
    }

    fn fail_turn<'a>(&'a self, turn_id: &'a TurnId, code: &'a str, message: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(self.host_fail_turn(turn_id, code, message))
    }

    fn abort_pending_start(&self) {
        self.host_abort_pending_start();
    }

    fn start_next_queued_turn(&self) -> Vec<LoopEffect> {
        self.host_start_next_queued_turn()
    }

    fn queued_input(&self) -> Option<crate::turn_engine::state::QueuedTurnInput> {
        self.engine.pop_queued_input()
    }
}