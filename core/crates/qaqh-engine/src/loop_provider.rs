#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;
use std::time::Duration;

use qaqh_protocol::{BlockId, ContentRef, ProviderFinish as VocabProviderFinish, TurnId};
use qaqh_protocol::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};
use qaqh_llm::model::Message;
use qaqh_llm::{ContentPart, Role};
use tokio::sync::watch;

use crate::turn_engine::Next;
use crate::turn_engine::{DeclaredToolUse, LoopInput};
use crate::ports::{ProviderPort, ProviderRequest, SessionSink};
use crate::progress::ProgressStream;
use crate::provider_port::{OwnerSink, clone_outcome};
use crate::progress::AttemptBlocks;
use crate::provider_job::{self, Evidence, ProviderFinish, ProviderOutcome};
use crate::context_manager::{WIDGET_STATE_NAME, assistant_text, widget_state_text};
use crate::session_input::unix_now_ms;
use crate::model_layers::{ContinuationLayer, RetryLayer};
use crate::session_loop::SessionLoop;
use crate::session_persist::{
    RESPONSE_PERSIST_FAILED, persist_failure_message, usage_to_vocab,
};

pub(crate) async fn provider_phase(loop_: &SessionLoop, turn_id: &TurnId, round: u32) -> Next {
    let retry_layer = RetryLayer::default();
    let sink: &dyn SessionSink = loop_;
    let port: &dyn ProviderPort = loop_;
    let cancel_rx = {
        let runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_ref() {
            Some(runtime) => runtime.cancel.subscribe(),
            None => return Next::None,
        }
    };

    let (steers, widget_contexts) = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_mut() {
            Some(runtime) => (
                std::mem::take(&mut runtime.steers),
                std::mem::take(&mut runtime.widget_contexts),
            ),
            None => return Next::None,
        }
    };
    for text in steers {
        push_user_message(loop_, turn_id, text, None).await;
    }
    if let Some(usage) = loop_.last_context()
        && let Some(reminder) = crate::handoff::soft_handoff_reminder(
            usage.used_tokens,
            usage.window_tokens,
            loop_.current_spec().soft_handoff_tokens,
        )
        && !loop_
            .soft_handoff_sent
            .swap(true, std::sync::atomic::Ordering::AcqRel)
    {
        push_user_message(loop_, turn_id, reminder, None).await;
    }
    if !widget_contexts.is_empty() {

        let payload =
            serde_json::to_string(&widget_contexts).unwrap_or_else(|_| "[]".to_string());
        let text = widget_state_text(&payload);

        let block = BlockView {
            block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
                .expect("block id is kernel-generated ulid text"),
            turn_id: Some(turn_id.clone()),
            ord: 0,
            kind: BlockKind::User,
            content: ContentRef::Inline { text: text.clone() },
            tool_call_id: None,
            created_at_ms: unix_now_ms().max(0) as u64,
            actor: Some(BlockActor::System),
            purpose: Some(V3InputPurpose::Interject),
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        };
        match sink.append_block(block).await {
            Ok(()) => {
                push_widget_message(loop_, turn_id, text).await;
            }
            Err(error) => log::warn!(
                "[loop] {} widget state persist failed: {error}",
                loop_.session_id()
            ),
        }
    }

    loop {
        let (messages, seed, blocks, attempt_no) = {
            let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(runtime) = runtime.as_mut() else { return Next::None };
            runtime.attempt_no += 1;
            let attempt_no = runtime.attempt_no;
            let spec = loop_.current_spec();
            let blocks = AttemptBlocks::new(turn_id.as_str(), &spec.provider.model);
            runtime.blocks = Some(blocks.clone());
            let mut request = runtime.messages.clone();
            let seed = runtime.text_seed.take();
            if let Some(prefix) = seed.clone() {
                let mut prefill = Message::new(
                    qaqh_llm::Role::Assistant,
                    vec![ContentPart::Text {
                        text: prefix,
                        provider_state: None,
                    }],
                );
                prefill.name = Some("qaqh_prefill".into());
                request.push(prefill);
            }
            (request, seed, blocks, attempt_no)
        };
        let progress = ProgressStream {
            sink: Arc::new(OwnerSink::new(Arc::clone(&loop_.owner))),
            blocks: blocks.clone(),
        };
        let outcome = port
            .run_round(ProviderRequest {
                turn_id: turn_id.clone(),
                round,
                messages,
                text_seed: seed,
                cancel: cancel_rx.clone(),
                progress: Some(progress),
            })
            .await;
        note_context(loop_, &outcome);

        let folded = {
            let sm = loop_.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.active_turn.as_ref().is_some_and(|active| active.folded_this_turn)
        };
        let retries_left = loop_
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map_or(0, |runtime| runtime.retries_left);
        let usage_vocab = outcome.usage.as_ref().map(usage_to_vocab);
        if let Some(usage) = usage_vocab.clone() {
            sink.context_usage_observed(turn_id, &blocks.model, usage);
        }

        match outcome.evidence {
            Evidence::NotStarted => {
                merge_side_usage(loop_, &outcome);
                let message = if outcome.cancelled {
                    "cancelled before provider request started".to_string()
                } else {
                    outcome
                        .error
                        .clone()
                        .unwrap_or_else(|| "provider request did not start".to_string())
                };
                return Next::Input(LoopInput::ProviderFailed { round, message });
            }

            Evidence::StartedUnknown => {
                let decision = retry_layer.classify(&outcome, attempt_no, retries_left, folded);
                if provider_job::retryable_failure(&outcome) && decision.retry {
                    merge_side_usage(loop_, &outcome);
                    if !outcome.partial_tools.is_empty() {
                        if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                            return Next::FailTurn(
                                RESPONSE_PERSIST_FAILED.to_string(),
                                persist_failure_message(&error),
                            );
                        }
                    }
                    if let Some(next) = arm_retry(
                        loop_, round, &retry_layer, attempt_no, &decision, &outcome,
                        ContinuationLayer::seed(&outcome), &cancel_rx,
                    ).await {
                        return next;
                    }
                    continue;
                }

                if let Err(error) = sink.seal_partial(turn_id, &blocks, &outcome).await {
                    return Next::FailTurn(
                        RESPONSE_PERSIST_FAILED.to_string(),
                        persist_failure_message(&error),
                    );
                }
                merge_side_usage(loop_, &outcome);
                let message = if outcome.cancelled {
                    "cancelled by turn cancel".to_string()
                } else {
                    outcome
                        .error
                        .clone()
                        .unwrap_or_else(|| "provider request failed".to_string())
                };
                return Next::Input(LoopInput::ProviderFailed { round, message });
            }
            Evidence::Terminal => {
                let decision = retry_layer.classify(&outcome, attempt_no, retries_left, folded);
                if decision.retry && outcome.finish == Some(ProviderFinish::Incomplete) {
                    merge_side_usage(loop_, &outcome);
                    if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                        return Next::FailTurn(
                            RESPONSE_PERSIST_FAILED.to_string(),
                            persist_failure_message(&error),
                        );
                    }
                    if let Some(next) = arm_retry(
                        loop_, round, &retry_layer, attempt_no, &decision, &outcome, None, &cancel_rx,
                    ).await {
                        return next;
                    }
                    continue;
                }

                if let Err(error) = sink.seal_response(turn_id, &blocks, &outcome).await {
                    return Next::FailTurn(
                        RESPONSE_PERSIST_FAILED.to_string(),
                        persist_failure_message(&error),
                    );
                }
                return match outcome.finish {
                    Some(ProviderFinish::Stop) => {
                        if !loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
                            .as_ref()
                            .is_some_and(|runtime| runtime.stop_hook_active)
                        {
                            if let Some(hooks) = loop_.hooks_ref() {
                                let cwd_str = loop_.current_cwd().to_string_lossy().to_string();
                                let last_assistant =
                                    outcome.message.as_ref().map(assistant_text);
                                let gate = hooks
                                    .stop_gate(last_assistant.as_deref(), false, &cwd_str)
                                    .await;
                                if let Some(block) = gate.and_then(|gate| gate.block) {
                                    push_user_message(
                                        loop_,
                                        turn_id,
                                        format!("[hooks:stop] {}: {}", block.source, block.reason),
                                        None,
                                    )
                                    .await;
                                    {
                                        let mut runtime = loop_.runtime
                                            .lock()
                                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                                        if let Some(runtime) = runtime.as_mut() {
                                            runtime.stop_hook_active = true;
                                        }
                                    }
                                    merge_side_usage(loop_, &outcome);

                                    continue;
                                }
                            }
                        }
                        Next::Input(LoopInput::ProviderCompleted {
                            round,
                            finish: VocabProviderFinish::Stop,
                            usage: usage_vocab,
                            tool_uses: Vec::new(),
                        })
                    }
                    Some(ProviderFinish::ToolUse) => {
                        let tool_uses = declared_uses(&outcome);
                        if tool_uses.is_empty() {
                            Next::Input(LoopInput::ProviderCompleted {
                                round,
                                finish: VocabProviderFinish::ToolUse,
                                usage: usage_vocab,
                                tool_uses: Vec::new(),
                            })
                        } else {
                            let mut assistant =
                                outcome.message.clone().unwrap_or_else(crate::session_persist::empty_assistant);
                            if !outcome.opaque_items.is_empty() {
                                let has_answer = assistant.parts.iter().any(|block| {
                                    matches!(block, qaqh_llm::model::ContentPart::Text { text, .. } if !text.is_empty())
                                });
                                let has_reasoning = assistant.parts.iter().any(|block| {
                                    matches!(block, qaqh_llm::model::ContentPart::Reasoning(reasoning) if reasoning.display_text().is_some_and(|t| !t.is_empty()))
                                });
                                let insert_at = if has_answer {
                                    assistant
                                        .parts
                                        .iter()
                                        .position(|block| matches!(block, qaqh_llm::model::ContentPart::Text { text, .. } if !text.is_empty()))
                                        .unwrap_or(assistant.parts.len())
                                } else if has_reasoning {
                                    assistant
                                        .parts
                                        .iter()
                                        .position(|block| matches!(block, qaqh_llm::model::ContentPart::Reasoning(reasoning) if reasoning.display_text().is_some_and(|t| !t.is_empty())))
                                        .unwrap_or(0)
                                } else {
                                    0
                                };
                                let opaque_blocks = outcome.opaque_items.iter().cloned().map(|item| {
                                    qaqh_llm::model::ContentPart::ServerItem(qaqh_llm::ServerItem { tool: None, call_id: None, state: None, provider_state: qaqh_llm::ProviderState { format: qaqh_llm::ProviderStateFormat::OpenAiResponses, data: item } })
                                });
                                assistant.parts.splice(insert_at..insert_at, opaque_blocks);
                            }
                            {
                                let mut runtime = loop_.runtime
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if let Some(runtime) = runtime.as_mut() {
                                    runtime.pending_assistant = Some(assistant);
                                }
                            }
                            Next::Input(LoopInput::ProviderCompleted {
                                round,
                                finish: VocabProviderFinish::ToolUse,
                                usage: usage_vocab,
                                tool_uses,
                            })
                        }
                    }

                    Some(ProviderFinish::Length) | Some(ProviderFinish::Incomplete)
                    | Some(ProviderFinish::Unknown) => {
                        {
                            let mut runtime = loop_.runtime
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(runtime) = runtime.as_mut() {
                                runtime.incomplete_reason = outcome.incomplete_reason.clone();
                            }
                        }
                        let vocab_finish = if ContinuationLayer::is_truncated(&outcome) {
                            VocabProviderFinish::MaxTokens
                        } else {
                            VocabProviderFinish::Error
                        };
                        Next::Input(LoopInput::ProviderCompleted {
                            round,
                            finish: vocab_finish,
                            usage: usage_vocab,
                            tool_uses: Vec::new(),
                        })
                    }
                    None => {
                        Next::Input(LoopInput::ProviderCompleted {
                            round,
                            finish: VocabProviderFinish::Error,
                            usage: usage_vocab,
                            tool_uses: Vec::new(),
                        })
                    }
                };
            }
        }
    }
                }

async fn arm_retry(
    loop_: &SessionLoop,
    round: u32,
    retry_layer: &RetryLayer,
    attempt_no: u32,
    decision: &crate::model_layers::RetryDecision,
    outcome: &ProviderOutcome,
    seed: Option<String>,
    cancel_rx: &watch::Receiver<bool>,
) -> Option<Next> {
    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(runtime) = runtime.as_mut() {
            runtime.retries_left = runtime.retries_left.saturating_sub(1);
            runtime.last_outcome = Some(clone_outcome(outcome));
            if let Some(seed) = seed {
                runtime.text_seed = Some(seed);
            }
        }
    }
    let sink: &dyn SessionSink = loop_;
    sink.retry_notice(
        attempt_no + 1,
        retry_layer.attempts(),
        decision.backoff_secs,
        &decision.error_text,
    );
    if decision.backoff_secs > 0 {
        let mut backoff_rx = cancel_rx.clone();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(decision.backoff_secs)) => {}
            _ = crate::interaction_ctrl::wait_for_turn_cancel(&mut backoff_rx) => {
                return Some(Next::Input(LoopInput::ProviderFailed {
                    round,
                    message: "cancelled by turn cancel".to_string(),
                }));
            }
        }
    }
    None
}

fn merge_side_usage(loop_: &SessionLoop, outcome: &ProviderOutcome) {
    let Some(vocab) = outcome.usage.as_ref().map(usage_to_vocab) else {
        return;
    };
    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(runtime) = runtime.as_mut() {
        crate::turn_engine::reducer::add_usage(&mut runtime.side_usage, Some(vocab));
    }
}

pub(crate) async fn push_user_message(
    loop_: &SessionLoop,
    _turn_id: &TurnId,
    text: impl Into<String>,
    _name: Option<String>,
) {
    let message = Message {
        msg_id: None,
        role: Role::User,
        name: None,
    parts: vec![qaqh_llm::model::ContentPart::Text { text: text.into(), provider_state: None }],
};
    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(runtime) = runtime.as_mut() {
        runtime.messages.push(message);
    }
    }

async fn push_widget_message(loop_: &SessionLoop, _turn_id: &TurnId, text: String) {
    push_user_message(loop_, _turn_id, text, Some(WIDGET_STATE_NAME.to_string())).await;
}

fn declared_uses(outcome: &ProviderOutcome) -> Vec<DeclaredToolUse> {
    outcome
        .message
        .as_ref()
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(|block| match block {
                    qaqh_llm::model::ContentPart::ToolCall(qaqh_llm::ToolCall {
                id,
                name,
                arguments: input,
                ..
            }) => {
                        Some(DeclaredToolUse {
                            call_id: qaqh_protocol::ToolCallId::new(id.clone().unwrap_or_default())
                                .expect("tool call id is provider-supplied non-empty text"),
                            tool_name: name.clone(),
                            input: input.clone(),
                        })
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn inject_failed_results(
    loop_: &SessionLoop,
    turn_id: &TurnId,
    outcome: &ProviderOutcome,
    blocks: &AttemptBlocks,
) -> Result<(), qaqh_session::db::DbError> {
    let sink: &dyn SessionSink = loop_;
    let mut taken = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime
            .as_mut()
            .map(|runtime| std::mem::take(&mut runtime.messages))
    };
    let Some(ref mut messages) = taken else {
        return Ok(());
    };
    let owned_outcome = clone_outcome(outcome);
    let result = sink
        .inject_failed_tool_results(turn_id, &owned_outcome, blocks, messages)
        .await;
    if let Some(messages) = taken {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(runtime) = runtime.as_mut() {
            runtime.messages = messages;
        }
    }
    result
}

fn note_context(loop_: &SessionLoop, outcome: &ProviderOutcome) {
    let spec = loop_.current_spec();
    let declared = spec.context_window;
    let base_url = spec.provider.base_url.as_str();
    let model = spec.provider.model.as_str();
    if let Some(usage) = outcome.usage.as_ref() {
        let used = crate::handoff::total_input(usage);
        crate::handoff::note_accepted(base_url, model, used, declared);
        let window = crate::handoff::effective_window(base_url, model, declared);
        let occupancy = crate::handoff::occupancy(usage, window);
        {
            let mut sm = loop_.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.observe_effective_window(window);
            sm.observe_occupancy(occupancy.clone());
        }
        *loop_
            .last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = occupancy;
    }
    if !outcome.cancelled
        && outcome
            .error
            .as_deref()
            .is_some_and(crate::handoff::is_context_overflow)
    {
        crate::handoff::note_overflow(base_url, model, declared);
    }
}
