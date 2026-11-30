pub(crate) struct TurnRuntime {
    pub messages: Vec<qaqh_types::Message>,
    pub text_seed: Option<String>,

    pub stop_hook_active: bool,

    pub steers: Vec<String>,

    pub widget_contexts: Vec<serde_json::Value>,

    pub attempt_no: u32,

    pub side_usage: Option<UsageInfo>,

    pub trigger: Option<crate::session_input::InterAgentEnvelope>,

    pub cancel: watch::Sender<bool>,

    _cancel_rx: watch::Receiver<bool>,

    pub last_outcome: Option<crate::provider_job::ProviderOutcome>,

    pub retry: Option<crate::loop_provider::RetryPlan>,

    pub blocks: Option<crate::progress::AttemptBlocks>,

    pub incomplete_reason: Option<String>,

    pub hook_context: Vec<String>,

    pub pending_assistant: Option<qaqh_types::Message>,
}

impl TurnRuntime {
    pub(crate) fn new(trigger: Option<crate::session_input::InterAgentEnvelope>) -> Self {
        let (cancel, cancel_rx) = watch::channel(false);
        Self {
            messages: Vec::new(),
            text_seed: None,
            stop_hook_active: false,
            steers: Vec::new(),
            widget_contexts: Vec::new(),
            attempt_no: 0,
            side_usage: None,
            trigger,
            cancel,
            _cancel_rx: cancel_rx,
            last_outcome: None,
            retry: None,
            blocks: None,
            incomplete_reason: None,
            hook_context: Vec::new(),
            pending_assistant: None,
        }
    }
}

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use qaqh_core_vocab::{BlockId, ContentRef, TurnId, TurnTerminal, UsageInfo};
use qaqh_ringing_v3::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};
use qaqh_types::Message;
use tokio::sync::{mpsc, watch};

use crate::loop_provider::{provider_phase, push_user_message};
use crate::loop_sm::DeclaredToolUse;
use crate::loop_sm::{LoopEffect, LoopInput};
use crate::ports::{DriverMsg, HookDirectives, SessionSink, ToolBatch, ToolExecutor};
use crate::session_input::{fold_tool_results, unix_now_ms};
use crate::session_loop::SessionLoop;
use crate::session_persist::{RESPONSE_PERSIST_FAILED, persist_failure_message};
use crate::tool_dispatch::is_control_plane_tool;

pub(crate) async fn run_driver(
    loop_weak: Weak<SessionLoop>,
    mut rx: mpsc::UnboundedReceiver<DriverMsg>,
) {
    while let Some(msg) = rx.recv().await {
        let Some(loop_) = loop_weak.upgrade() else {
            break;
        };
        match msg {
            DriverMsg::Effects(effects) => execute_effects(&loop_, effects).await,
            DriverMsg::Shutdown => break,
        }
    }
}

async fn execute_effects(loop_: &Arc<SessionLoop>, effects: Vec<LoopEffect>) {
    let mut queue: VecDeque<LoopEffect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        match effect {
            LoopEffect::PersistStartTurn { turn_id, input_id } => {
                match persist_start_turn(loop_, &turn_id, &input_id).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort => {

                        abort_pending_start(loop_, &turn_id);
                        Box::pin(drain_next(loop_)).await;
                    }
                    Next::None => {}
                }
            }
            LoopEffect::EmitActivity { state, turn_id } => {
                let sink: &dyn SessionSink = loop_.as_ref();
                sink.emit_activity(state, turn_id.as_ref());
            }
            LoopEffect::EmitTurnPhase { turn_id, phase } => {
                let sink: &dyn SessionSink = loop_.as_ref();
                sink.turn_phase(&turn_id, phase);
            }
            LoopEffect::CallProvider { turn_id, round, messages: _ } => {
                match provider_phase(loop_, &turn_id, round).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::ExecuteToolBatch { turn_id, uses } => {
                match tool_batch_phase(loop_, &turn_id, uses).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::RequestInteraction { .. } => {

                log::debug!("[loop] {} RequestInteraction reserved for pause/resume surface", loop_.session_id);
            }
            LoopEffect::FoldModelToolOutputs => fold_phase(loop_).await,
            LoopEffect::FinishTurn { turn_id, terminal, usage } => {
                finish_turn_phase(loop_, &turn_id, terminal, usage).await;
            }
            LoopEffect::ScheduleNextQueuedTurn => {

                for effect in start_next_queued_turn(loop_) {
                    queue.push_back(effect);
                }
            }
        }
    }
}

fn feed(loop_: &Arc<SessionLoop>, queue: &mut VecDeque<LoopEffect>, input: LoopInput) {
    let effects = loop_.step_sm(input);
    for effect in effects {
        queue.push_back(effect);
    }
}

pub(crate) enum Next {

    Input(LoopInput),

    FailTurn(String, String),

    Abort,
    None,
}

async fn persist_start_turn(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    input_id: &qaqh_core_vocab::InputId,
) -> Next {
    let sink: &dyn SessionSink = loop_.as_ref();

    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if runtime.is_none() {
            *runtime = Some(TurnRuntime::new(None));
        }
    }
    let pending = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map(|active| active.pending_input.clone())
    };
    let Some(queued) = pending else {
        return Next::None;
    };

    let mut hook_context: Vec<String> = Vec::new();
    if let Some(hooks) = loop_.hooks_ref() {
        let typed = queued.subagent_terminal.is_none() && !queued.as_system;
        let cwd_str = loop_.current_cwd().to_string_lossy().to_string();
        let gate = hooks.prompt_gate(&queued.text, typed, &cwd_str).await;
        if let Some(block) = gate.block {
            sink.prompt_blocked(&format!("{}: {}", block.source, block.reason));
            return Next::Abort;
        }
        hook_context = gate.additional_context;
    }
    if let Err(error) = sink.start_turn(turn_id, input_id).await {
        log::error!("[loop] {} start turn failed: {error}", loop_.session_id);
        return Next::Abort;
    }
    if let Err(error) = sink.append_block(crate::session_input::owner_input_block(turn_id, &queued)).await {
        log::error!("[loop] {} append input failed: {error}", loop_.session_id);

        sink.interrupt_turn(turn_id, crate::session_persist::InterruptReason::Crash).await;
        return Next::Abort;
    }

    let widget_context = queued.widget_context.clone();

    let snapshot = match sink.snapshot().await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            log::error!(
                "[loop] {} context assembly failed: {error}",
                loop_.session_id
            );
            return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
        }
    };
    let opaque_map = match sink.load_opaque_items().await {
        Ok(map) => map,
        Err(error) => {
            log::error!(
                "[loop] {} opaque items assembly failed: {error}",
                loop_.session_id
            );
            return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
        }
    };
    let mut messages =
        crate::session_input::assemble_messages_with_opaque(&loop_.session_id, &snapshot, &opaque_map);

    let carried = loop_.last_context();
    if carried.is_some() {
        loop_
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_occupancy(carried);
    }
    let cwd = loop_.effective_workspace();
    let spec = loop_.current_spec();
    let system = crate::session_agent::prompt::system_prompt(
        &spec,
        &cwd,
        &loop_.session_id,
        &loop_.port.prompt_routing_entries(),
    );
    messages.insert(
        0,
        Message {
            msg_id: None,
            role: "system".into(),
            name: None,
            content: vec![qaqh_types::ContentBlock::Text { text: system }],
        },
    );

    for context in &hook_context {
        messages.push(Message {
            msg_id: None,
            role: "user".into(),
            name: None,
            content: vec![qaqh_types::ContentBlock::Text {
                text: format!("[hooks] {context}"),
            }],
        });
    }
    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
    })
}

async fn tool_batch_phase(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    uses: Vec<DeclaredToolUse>,
) -> Next {
    let sink: &dyn SessionSink = loop_.as_ref();
    let round = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map_or(0, |active| active.round)
    };

    let mut denials: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut asks: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut rewrites: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::new();
    let hook_cwd = loop_.current_cwd().to_string_lossy().to_string();
    if let Some(hooks) = loop_.hooks_ref() {
        for use_ in &uses {
            if is_control_plane_tool(&use_.tool_name) {
                continue;
            }
            if let Some(gate) = hooks
                .pre_tool_use_gate(&use_.tool_name, use_.input.clone(), &hook_cwd)
                .await
            {
                if let Some(denial) = gate.denial {
                    denials.insert(use_.call_id.as_str().to_string(), format!("{}: {}", denial.source, denial.reason));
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
        let runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_ref() {
            Some(runtime) => runtime.cancel.subscribe(),
            None => return Next::None,
        }
    };
    let executor: &dyn ToolExecutor = loop_.as_ref();
    let batch = ToolBatch {
        turn_id: turn_id.clone(),
        round,
        uses: effective_uses,
        cancel: cancel_rx,
        hook: HookDirectives {
            denials,
            asks,
            cwd: hook_cwd,
        },
    };
    let outcome = executor.execute_batch(batch).await;
    if let Some((code, message)) = outcome.persist_failure {
        return Next::FailTurn(code, message);
    }

    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
        handed_off: outcome.handed_off,
    })
}

async fn fold_phase(loop_: &Arc<SessionLoop>) {
    let sink: &dyn SessionSink = loop_.as_ref();
    let turn_id = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map(|active| active.turn_id.clone())
    };
    let Some(turn_id) = turn_id else { return };
    let (context, threshold_pct) = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (context, threshold) = sm
            .active_turn
            .as_ref()
            .map_or((None, 0.0), |active| {
                (active.context.clone(), active.turn_config.auto_compact_threshold)
            });
        (context, crate::handoff::threshold_pct(threshold).unwrap_or(100))
    };
    let Some(context) = context else { return };
    let folded = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_mut() {
            Some(runtime) => fold_tool_results(&mut runtime.messages),
            None => return,
        }
    };
    let text = crate::handoff::forced_reminder(folded, context, threshold_pct);

    let block = BlockView {
        block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
            .expect("block id is kernel-generated ulid text"),
        turn_id: Some(turn_id.clone()),
        ord: 0,
        kind: BlockKind::User,
        content: ContentRef::Inline { text: text.clone() },
        tool_call_id: None,
        created_at_ms: unix_now_ms().max(0) as u64,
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
        log::error!(
            "[loop] {} watchdog input persist failed: {error}",
            loop_.session_id
        );
    }
    push_user_message(loop_, &turn_id, text, None).await;
}

async fn finish_turn_phase(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    terminal: TurnTerminal,
    usage: Option<UsageInfo>,
) {
    let sink: &dyn SessionSink = loop_.as_ref();
    let side = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.as_mut().and_then(|runtime| runtime.side_usage.take())
    };
    let mut merged = usage;
    if let Some(side) = side {
        crate::loop_sm::reducer::add_usage(&mut merged, Some(side));
    }

    let terminal = match terminal {
        TurnTerminal::Failed { code, message } => {
            let reason = {
                let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                runtime.as_mut().and_then(|runtime| runtime.incomplete_reason.take())
            };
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
    {
        let mut sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !sm.queued_inputs.is_empty() {
            loop_.draining.store(true, std::sync::atomic::Ordering::Release);
        }
        sm.clear_active(turn_id);
    }
    *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    loop_.touch_activity();
}

async fn fail_turn_driver(loop_: &Arc<SessionLoop>, turn_id: &TurnId, code: &str, message: &str) {
    finish_turn_phase(
        loop_,
        turn_id,
        TurnTerminal::Failed {
            code: code.to_string(),
            message: message.to_string(),
        },
        None,
    )
    .await;

    drain_next(loop_).await;
}

fn abort_pending_start(loop_: &Arc<SessionLoop>, _turn_id: &TurnId) {
    {
        let mut sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !sm.queued_inputs.is_empty() {
            loop_.draining.store(true, std::sync::atomic::Ordering::Release);
        }
        sm.abort_pending_start();
    }
    *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn start_next_queued_turn(loop_: &Arc<SessionLoop>) -> Vec<LoopEffect> {
    let Some(mut queued) = loop_.pop_queued_input() else {
        loop_.draining.store(false, std::sync::atomic::Ordering::Release);
        return Vec::new();
    };

    if matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::QueueOnly) {
        queued.purpose = qaqh_ringing_v3::InputPurpose::TriggerTurn;
    }
    if loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none() {
        let trigger = if queued.subagent_terminal.is_none() {
            queued.inter_agent.clone()
        } else {
            None
        };
        let runtime = TurnRuntime::new(trigger);
        *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
    }
    loop_.touch_activity();
    let effects = loop_.step_sm(LoopInput::SendInput(queued));
    loop_.draining.store(false, std::sync::atomic::Ordering::Release);
    effects
}

async fn drain_next(loop_: &Arc<SessionLoop>) {
    let effects = start_next_queued_turn(loop_);
    if !effects.is_empty() {
        execute_effects(loop_, effects).await;
    }
}
