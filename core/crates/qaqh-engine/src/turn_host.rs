#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{ActivityState, BlockId, ContentRef, InputId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_protocol::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};

use crate::loop_provider::push_user_message;
use crate::ports::{BoxFuture, SessionSink};
use crate::context_manager::{
    assemble_messages_with_resources, collect_attachment_blob_hashes, fold_tool_results,
    hook_context_messages, pressure_reminder, pressure_threshold_pct, system_prompt_message,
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
        let attachment_hashes = collect_attachment_blob_hashes(&snapshot);
        let attachment_texts = if attachment_hashes.is_empty() {
            std::collections::HashMap::new()
        } else {
            match sink.load_blob_texts(attachment_hashes).await {
                Ok(map) => map,
                Err(error) => {
                    log::error!(
                        "[loop] {} attachment assembly failed: {error}",
                        self.session_id()
                    );
                    return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
                }
            }
        };
        let mut messages = assemble_messages_with_resources(
            &self.session_id(),
            &snapshot,
            &opaque_map,
            &attachment_texts,
        );

        let carried = self.last_context();
        if carried.is_some() {
            self.engine.observe_occupancy(carried);
        }
        let cwd = self.effective_workspace();
        let spec = self.current_spec();
        messages.insert(
            0,
            system_prompt_message(&spec, &cwd, &self.session_id()),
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

    pub(crate) fn current_pressure(&self) -> crate::turn_engine::input::ContextPressure {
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
                    !assistant.parts.iter().any(|block| {
                        matches!(
                            block,
                            qaqh_llm::model::ContentPart::Text { text, .. } if !text.is_empty()
                        ) || matches!(
                            block,
                            qaqh_llm::model::ContentPart::Reasoning(reasoning) if reasoning.display_text().is_some_and(|t| !t.is_empty())
                        )
                    })
                })
                .map(|assistant| {
                    assistant
                        .parts
                        .iter()
                        .filter_map(|block| match block {
                            qaqh_llm::model::ContentPart::ServerItem(qaqh_llm::ServerItem { provider_state: qaqh_llm::ProviderState { format: qaqh_llm::ProviderStateFormat::OpenAiResponses, data: item }, .. }) => Some(item.clone()),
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
        self.settle_pending_suspension().await;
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

        if matches!(queued.purpose, qaqh_protocol::InputPurpose::QueueOnly) {
            queued.purpose = qaqh_protocol::InputPurpose::TriggerTurn;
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
        interaction_id: qaqh_protocol::InteractionId,
        call_id: qaqh_protocol::ToolCallId,
    ) {
        let turn_id = self.engine.active_turn_id();
        let sink: &dyn SessionSink = self;
        sink.emit_activity(ActivityState::WaitingUser, turn_id.as_ref());
        self.spawn_suspend_waiter(interaction_id, call_id);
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
}
