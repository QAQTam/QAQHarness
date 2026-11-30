#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::{
    sync::{
        Arc,
        atomic::AtomicBool,
    },
    time::Instant,
};

use qaqh_types::{ContentBlock, Message};

use crate::provider_display::{
    ToolInputStream, due, flush_text_before_tool, flush_tool_input_tails, publish_text_if_grown,
    publish_tool_input,
};
use crate::provider_job::{
    Evidence, MAX_PARTIAL_TEXT_BYTES, PartialToolCall, ProviderFinish, ProviderOutcome,
    ProviderRequestSpec, failed_after_start,
};
use crate::progress::{ProgressBlockKind, ProgressStream};

pub(crate) async fn stream_once(
    spec: ProviderRequestSpec,
    messages: Vec<Message>,
    user_id: String,
    flag: &Arc<AtomicBool>,
    display: Option<ProgressStream>,
    text_seed: Option<String>,
) -> ProviderOutcome {
    let mut final_event = None;
    let mut stream_usage = None;
    let mut stream_error = None;
    let mut stream_error_kind = None;
    let mut duplicate_done = false;
    let seed = text_seed.unwrap_or_default();
    let mut partial_text = seed.clone();
    let mut partial_reasoning = String::new();
    let mut last_emit: Option<Instant> = None;

    let mut published_answer_len = 0usize;
    let mut published_reasoning_len = 0usize;
    let mut first_output_at: Option<Instant> = None;
    let mut last_output_at: Option<Instant> = None;
    let mut tool_args: HashMap<usize, ToolInputStream> = HashMap::new();
    let result = qaqh_gate::chat_stream(
        &spec.provider,
        messages,
        spec.tools,
        spec.max_tokens,
        spec.effort,
        Some(user_id),
        Some(flag),
        &mut |event| {

            if matches!(
                event,
                qaqh_gate::StreamEvent::ContentDelta(_)
                    | qaqh_gate::StreamEvent::ReasoningDelta { .. }
                    | qaqh_gate::StreamEvent::ToolCallProgress { .. }
                    | qaqh_gate::StreamEvent::NativeToolProgress { .. }
            ) {
                let at = Instant::now();
                first_output_at.get_or_insert(at);
                last_output_at = Some(at);
            }
            match event {
                qaqh_gate::StreamEvent::Done {
                    raw_message,
                    usage,
                    stop_reason,
                } => {
                    if final_event.is_some() {
                        duplicate_done = true;
                    }
                    final_event = Some((raw_message, usage, stop_reason));
                }
                qaqh_gate::StreamEvent::UsageUpdate(usage) => {
                    stream_usage = Some(usage);
                }
            qaqh_gate::StreamEvent::Error { kind, message } => {
                stream_error_kind = Some(kind);
                stream_error = Some(message);
                }
                qaqh_gate::StreamEvent::ContentDelta(text) => {
                    if partial_text.len() < MAX_PARTIAL_TEXT_BYTES {
                        partial_text.push_str(&text);
                    }
                    if let Some(display) = &display
                        && due(&mut last_emit)
                    {
                        publish_text_if_grown(
                            display,
                            ProgressBlockKind::Answer,
                            &partial_text,
                            &mut published_answer_len,
                        );
                    }
                }
                qaqh_gate::StreamEvent::ReasoningDelta { kind, text } => {
                    if !kind.is_displayable() {
                        return;
                    }
                    if partial_reasoning.len() < MAX_PARTIAL_TEXT_BYTES {
                        partial_reasoning.push_str(&text);
                    }
                    if let Some(display) = &display
                        && due(&mut last_emit)
                    {
                        publish_text_if_grown(
                            display,
                            ProgressBlockKind::Reasoning,
                            &partial_reasoning,
                            &mut published_reasoning_len,
                        );
                    }
                }
                qaqh_gate::StreamEvent::ToolCallProgress {
                    index,
                    id,
                    name,
                    args_chunk,
                } => {
                    if id.is_empty() {
                        return;
                    }
                    let entry = tool_args
                        .entry(index)
                        .or_insert_with(|| ToolInputStream::new(id, false));
                    if entry.name != name {
                        entry.rebind(name);
                    }

                    entry.push_fragment(&args_chunk);

                    if let Some(display) = &display
                        && (entry.mark_complete() || due(&mut last_emit))
                    {
                        flush_text_before_tool(
                            display,
                            &partial_text,
                            &partial_reasoning,
                            &mut published_answer_len,
                            &mut published_reasoning_len,
                        );
                        publish_tool_input(display, entry);
                    }
                }
                qaqh_gate::StreamEvent::NativeToolProgress {
                    index,
                    call_id,
                    name,
                    input_so_far,
                    ..
                } => {
                    let Some(call_id) = call_id.filter(|id| !id.is_empty()) else {
                        return;
                    };
                    let name = name.unwrap_or_default();

                    let entry = tool_args
                        .entry(index)
                        .or_insert_with(|| ToolInputStream::new(call_id.clone(), true));
                    entry.call_id = call_id;
                    if entry.name != name {
                        entry.rebind(name);
                    }
                    entry.absorb_snapshot(&input_so_far);
                    if let Some(display) = &display
                        && (entry.mark_complete() || due(&mut last_emit))
                    {
                        flush_text_before_tool(
                            display,
                            &partial_text,
                            &partial_reasoning,
                            &mut published_answer_len,
                            &mut published_reasoning_len,
                        );
                        publish_tool_input(display, entry);
                    }
                }
                qaqh_gate::StreamEvent::WebSearchStatus(_) => {}

                qaqh_gate::StreamEvent::Retrying {
                    attempt,
                    max_retries,
                    delay_secs,
                    error,
                } => {
                    if let Some(display) = &display {
                        display.sink.retrying(crate::progress::RetryingProgress {
                            turn_id: &display.blocks.turn_id,
                            attempt,
                            max_attempts: max_retries,
                            delay_secs,
                            error: &error,
                        });
                    }
                }
            }
        },
    )
    .await;

    if let Some(display) = &display {
        flush_text_before_tool(
            display,
            &partial_text,
            &partial_reasoning,
            &mut published_answer_len,
            &mut published_reasoning_len,
        );
    }

    flush_tool_input_tails(&display, &mut tool_args);
    if let Err(error) = result {
        let detail = stream_error.unwrap_or_else(|| error.to_string());
        let mut outcome = failed_after_start(&detail, stream_error_kind);
        outcome.partial_text = (!partial_text.is_empty()).then_some(partial_text);
        outcome.partial_reasoning = (!partial_reasoning.is_empty()).then_some(partial_reasoning);
        outcome.partial_tools = tool_args
            .drain()
            .map(|(_, stream)| PartialToolCall {
                call_id: stream.call_id,
                name: stream.name,
                args_text: stream.text,
                complete: stream.completed,
            })
            .collect();
        outcome.generated_ms = output_window_ms(first_output_at, last_output_at);

        outcome.usage = stream_usage;
        return outcome;
    }
    if duplicate_done {
        return failed_after_start("provider emitted multiple terminal Done events", None);
    }
    let Some((raw_message, done_usage, stop_reason)) = final_event else {
        return failed_after_start("missing terminal provider response", None);
    };
    if raw_message.role != "assistant" {
        return failed_after_start("provider response role is not assistant", None);
    }

    let mut neutral_blocks = Vec::with_capacity(raw_message.content.len());
    let mut opaque_items = Vec::new();
    for block in raw_message.content {
        match block {
            ContentBlock::ResponseOutputItem { item } => opaque_items.push(item),
            other => neutral_blocks.push(other),
        }
    }
    let mut message = Message {
        msg_id: raw_message.msg_id,
        role: raw_message.role,
        name: raw_message.name,
        content: neutral_blocks,
    };
    if !seed.is_empty() {

        match message
            .content
            .iter_mut()
            .find_map(|block| match block {
                ContentBlock::Text { text } => Some(text),
                _ => None,
            }) {
            Some(first_text) => {
                let combined = format!("{seed}{}", &*first_text);
                *first_text = combined;
            }
            None => message
                .content
                .insert(0, ContentBlock::Text { text: seed }),
        }
    }
    let partial_tools = corrupt_tool_calls(&message);
    let (finish, incomplete_reason) = classify(stop_reason.as_deref(), &message);
    ProviderOutcome {
        evidence: Evidence::Terminal,
        message: Some(message),
        opaque_items,
        usage: done_usage.or(stream_usage),
        generated_ms: output_window_ms(first_output_at, last_output_at),
        stop_reason,
        finish: Some(finish),
        incomplete_reason,
        partial_text: (!partial_text.is_empty()).then_some(partial_text),
        partial_reasoning: (!partial_reasoning.is_empty()).then_some(partial_reasoning),
        partial_tools,
        error: None,
        cancelled: false,
        failure_kind: None,
        error_kind: None,
    }
}

fn corrupt_tool_calls(message: &Message) -> Vec<PartialToolCall> {
    message
        .content
        .iter()
        .enumerate()
        .filter_map(|(idx, block)| match block {
            ContentBlock::ToolUse { id, name, input }
                if block.is_hanging_tool_use() || input.is_null() =>
            {
                Some(PartialToolCall {
                    call_id: if id.is_empty() {
                        format!("truncated_{idx}")
                    } else {
                        id.clone()
                    },
                    name: if name.is_empty() {
                        "unknown".to_owned()
                    } else {
                        name.clone()
                    },
                    args_text: String::new(),
                    complete: false,
                })
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn classify(stop_reason: Option<&str>, message: &Message) -> (ProviderFinish, Option<String>) {
    let has_corrupt_tool = !corrupt_tool_calls(message).is_empty();
    if has_corrupt_tool {

        for block in &message.content {
            let ContentBlock::ToolUse { id, name, input } = block else {
                continue;
            };
            let hanging = block.is_hanging_tool_use();
            if hanging || input.is_null() {

                log::warn!(
                    target: "qaqh_gate::provider_classify",
                    "[provider] corrupt tool call at classify (id={id:?}, name={name:?}, \
                     hanging={hanging}, input_null={}, stop_reason={stop_reason:?})",
                    input.is_null(),
                );
            }
        }

        let length_cut = matches!(
            stop_reason,
            Some("length" | "max_tokens" | "max_output_tokens" | "MAX_TOKENS")
        );
        return (
            ProviderFinish::Incomplete,
            Some(if length_cut {
                "tool arguments truncated at the provider output token limit".into()
            } else {
                "truncated or invalid tool call arguments".into()
            }),
        );
    }
    let declares_tools = message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::ToolUse { .. }));
    match stop_reason {
        Some("tool_use" | "tool_calls" | "FUNCTION_CALL") if declares_tools => {
            (ProviderFinish::ToolUse, None)
        }
        Some("tool_use" | "tool_calls" | "FUNCTION_CALL") => (
            ProviderFinish::Incomplete,
            Some("provider reported tool stop without tool declarations".into()),
        ),
        Some("length" | "max_tokens" | "max_output_tokens" | "MAX_TOKENS") => (
            ProviderFinish::Length,
            Some("provider truncated response at token limit".into()),
        ),
        Some("incomplete" | "content_filter" | "SAFETY" | "RECITATION") => (
            ProviderFinish::Incomplete,
            Some(format!(
                "provider reported incomplete finish: {}",
                stop_reason.unwrap_or_default()
            )),
        ),
        Some("stop" | "end_turn" | "stop_sequence" | "completed" | "STOP") if !declares_tools => {
            (ProviderFinish::Stop, None)
        }
        Some("stop" | "end_turn" | "stop_sequence" | "completed" | "STOP") => {
            (ProviderFinish::ToolUse, None)
        }
        None => (
            ProviderFinish::Unknown,
            Some("provider stream ended without terminal stop reason".into()),
        ),
        Some(other) => (
            ProviderFinish::Unknown,
            Some(format!("unrecognized provider stop reason: {other}")),
        ),
    }
}

fn output_window_ms(first: Option<Instant>, last: Option<Instant>) -> Option<u64> {
    match (first, last) {
        (Some(first), Some(last)) => Some(last.saturating_duration_since(first).as_millis() as u64),
        _ => None,
    }
}
