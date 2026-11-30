
use std::sync::Arc;
use std::time::Duration;

use qaqh_core_vocab::{BlockId, ContentRef, ProviderFinish as VocabProviderFinish, TurnId};
use qaqh_ringing_v3::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};
use qaqh_types::Message;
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
use crate::session_loop::{MAX_TURN_RETRIES, SessionLoop};
use crate::session_persist::{
    RESPONSE_PERSIST_FAILED, persist_failure_message, usage_to_vocab,
};

pub(crate) struct RetryPlan {

    pub backoff_secs: u64,

    pub error_text: String,

    pub seed: Option<String>,
}

pub(crate) async fn provider_phase(loop_: &SessionLoop, turn_id: &TurnId, round: u32) -> Next {
    let sink: &dyn SessionSink = loop_;
    let port: &dyn ProviderPort = loop_;
    let cancel_rx = {
        let runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_ref() {
            Some(runtime) => runtime.cancel.subscribe(),
            None => return Next::None,
        }
    };

    let (steers, widget_contexts, retry_plan) = {
        let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_mut() {
            Some(runtime) => (
                std::mem::take(&mut runtime.steers),
                std::mem::take(&mut runtime.widget_contexts),
                runtime.retry.take(),
            ),
            None => return Next::None,
        }
    };
    for text in steers {
        push_user_message(loop_, turn_id, text, None).await;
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

    if let Some(plan) = retry_plan {
        let attempt = {
            let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match runtime.as_mut() {
                Some(runtime) => {
                    runtime.attempt_no += 1;
                    runtime.attempt_no
                }
                None => return Next::None,
            }
        };
        if plan.backoff_secs > 0 {
            sink.retry_notice(
                attempt,
                1 + MAX_TURN_RETRIES,
                plan.backoff_secs,
                &plan.error_text,
            );

            let mut backoff_rx = cancel_rx.clone();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(plan.backoff_secs)) => {}
                _ = wait_for_turn_cancel(&mut backoff_rx) => {
                    return Next::Input(LoopInput::ProviderFailed {
                        round,
                        retryable: false,
                        message: "cancelled by turn cancel".to_string(),
                    });
                }
            }
        } else {
            sink.retry_notice(attempt, 1 + MAX_TURN_RETRIES, 0, &plan.error_text);
        }
        if let Some(seed) = plan.seed {
            let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(runtime) = runtime.as_mut() {
                runtime.text_seed = Some(seed);
            }
        }
    }

    let (messages, seed, blocks, attempt_no) = {
        let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(runtime) = runtime.as_mut() else { return Next::None };
        runtime.attempt_no += 1;
        let attempt_no = runtime.attempt_no;
        let spec = loop_.current_spec();
        let blocks = AttemptBlocks::new(turn_id.as_str(), &spec.provider.model);
        runtime.blocks = Some(blocks.clone());
        let mut request = runtime.messages.clone();
        let seed = runtime.text_seed.take();
        if let Some(prefix) = seed.clone() {
            request.push(Message {
                msg_id: None,
                role: "assistant".into(),

                name: Some("qaqh_prefill".into()),
                content: vec![qaqh_types::ContentBlock::Text { text: prefix }],
            });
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

    let budget = {
        let sm = loop_.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map_or(0, |active| active.retry_budget)
    };
    let folded = {
        let sm = loop_.engine.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().is_some_and(|active| active.folded_this_turn)
    };
    let retryable_raw = provider_job::retryable_failure(&outcome);
    let usage_vocab = outcome.usage.as_ref().map(usage_to_vocab);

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
            Next::Input(LoopInput::ProviderFailed {
                round,
                retryable: false,
                message,
            })
        }

        Evidence::StartedUnknown => {
            if budget > 0 && !folded && retryable_raw {
                merge_side_usage(loop_, &outcome);
                let delay_secs = turn_retry_backoff_secs(attempt_no);
                let error_text = outcome
                    .error
                    .clone()
                    .unwrap_or_else(|| "provider request failed".to_string());
                let plan = if outcome.partial_text.as_deref().is_some_and(|t| !t.trim().is_empty()) {

                    RetryPlan {
                        backoff_secs: delay_secs,
                        error_text: error_text.clone(),
                        seed: outcome.partial_text.clone(),
                    }
                } else {

                    RetryPlan {
                        backoff_secs: delay_secs,
                        error_text: error_text.clone(),
                        seed: None,
                    }
                };
                {
                    let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(runtime) = runtime.as_mut() {
                        runtime.retry = Some(plan);
                        runtime.last_outcome = Some(clone_outcome(&outcome));
                    }
                }
                if !outcome.partial_tools.is_empty() {

                    if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                        return Next::FailTurn(
                            RESPONSE_PERSIST_FAILED.to_string(),
                            persist_failure_message(&error),
                        );
                    }
                }
                Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: true,
                    message: error_text,
                })
            } else {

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
                Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: false,
                    message,
                })
            }
        }
        Evidence::Terminal => {

            if budget > 0
                && outcome.finish == Some(ProviderFinish::Incomplete)
                && !outcome.partial_tools.is_empty()
            {
                merge_side_usage(loop_, &outcome);
                let error_text = outcome
                    .incomplete_reason
                    .clone()
                    .unwrap_or_else(|| "incomplete tool call".to_string());
                {
                    let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(runtime) = runtime.as_mut() {
                        runtime.retry = Some(RetryPlan {
                            backoff_secs: 0,
                            error_text: error_text.clone(),
                            seed: None,
                        });
                        runtime.last_outcome = Some(clone_outcome(&outcome));
                    }
                }
                if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                    return Next::FailTurn(
                        RESPONSE_PERSIST_FAILED.to_string(),
                        persist_failure_message(&error),
                    );
                }
                return Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: true,
                    message: error_text,
                });
            }

            if let Err(error) = sink.seal_response(turn_id, &blocks, &outcome).await {
                return Next::FailTurn(
                    RESPONSE_PERSIST_FAILED.to_string(),
                    persist_failure_message(&error),
                );
            }
            match outcome.finish {
                Some(ProviderFinish::Stop) => {

                    if !loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
                                    let mut runtime = loop_.engine.runtime
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    if let Some(runtime) = runtime.as_mut() {
                                        runtime.stop_hook_active = true;
                                    }
                                }
                                merge_side_usage(loop_, &outcome);

                                return Box::pin(provider_phase(loop_, turn_id, round)).await;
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
                        for item in &outcome.opaque_items {
                            assistant.content.push(qaqh_types::ContentBlock::ResponseOutputItem {
                                item: item.clone(),
                            });
                        }
                        {
                            let mut runtime = loop_.engine.runtime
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
                        let mut runtime = loop_.engine.runtime
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(runtime) = runtime.as_mut() {
                            runtime.incomplete_reason = outcome.incomplete_reason.clone();
                        }
                    }
                    let vocab_finish = match outcome.finish {
                        Some(ProviderFinish::Length) => VocabProviderFinish::MaxTokens,
                        _ => VocabProviderFinish::Error,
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
            }
        }
    }
}

fn merge_side_usage(loop_: &SessionLoop, outcome: &ProviderOutcome) {
    let Some(vocab) = outcome.usage.as_ref().map(usage_to_vocab) else {
        return;
    };
    let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(runtime) = runtime.as_mut() {
        crate::turn_engine::reducer::add_usage(&mut runtime.side_usage, Some(vocab));
    }
}

pub(crate) async fn push_user_message(
    loop_: &SessionLoop,
    _turn_id: &TurnId,
    text: impl Into<String>,
    name: Option<String>,
) {
    let message = Message {
        msg_id: None,
        role: "user".into(),
        name,
        content: vec![qaqh_types::ContentBlock::Text { text: text.into() }],
    };
    let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
                .content
                .iter()
                .filter_map(|block| match block {
                    qaqh_types::ContentBlock::ToolUse { id, name, input } => {
                        Some(DeclaredToolUse {
                            call_id: qaqh_core_vocab::ToolCallId::new(id.clone())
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
        let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let mut runtime = loop_.engine.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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

fn turn_retry_backoff_secs(attempt: u32) -> u64 {
    2u64.saturating_pow(attempt.saturating_sub(1)).min(8)
}

async fn wait_for_turn_cancel(cancel: &mut watch::Receiver<bool>) {
    while !*cancel.borrow() {
        if cancel.changed().await.is_err() {
            return;
        }
    }
}
