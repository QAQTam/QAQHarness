//! 单次 gate 流式调用的驱动核心(v4.10 P5-2 自 provider_job.rs 拆出):
//! 请求构造、取消观测、流式事件归类与部分产物收集。取消后照常 await 到
//! 终态——门面证据(partial 文本/工具参数)只有 future 跑完才齐。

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

/// 驱动一次 gate 流式调用并分类结果(run_round 的 async 核心)。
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
    // 已发布到 display 的累积文本长度：判重尺，见 publish_text_if_grown。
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
            // 产出锚点按**到达 gate** 的碎片计,不等节流发布:节流管展示频率,
            // 管不着模型实际产出到哪儿了。`return` 早退的碎片同样是产出证据。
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
                    // 每一片都喂：节流只管发布频率，管不着计数。
                    entry.push_fragment(&args_chunk);
                    // 参数一吐完就抢发一帧（不等下一个窗）：这是"第一个工具到手即可
                    // 解析"的那一帧，仍然只是展示旁路。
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
                    // 原生面是**累计快照**语义（替换），不是增量：同一身份换正文时
                    // 保留估算器状态，只做快照吸收。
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
                // 重试可见性(此前整类被吞,UI 永远看不到"正在重试"):原样透传
                // attempt/max/delay/原因,display 缺席时按无展示旁路处理。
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
    // 流末全文兜底：排在工具尾巴之前，且以已发布长度判重——已经因工具帧
    // 冲刷过的全文不再补发，answer 的 MessageDelta 序列因此保持连续。
    if let Some(display) = &display {
        flush_text_before_tool(
            display,
            &partial_text,
            &partial_reasoning,
            &mut published_answer_len,
            &mut published_reasoning_len,
        );
    }
    // 无论这条出口走向哪里，先补欠的尾巴：失败/重复 Done 的回合同样有过在飞的
    // 参数，渲染层要的是「模型最后吐到哪」。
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
        // 失败 attempt 已见的使用量不丢:重发后的 usage 累计与账本都以此
        // 为准(此前直接丢弃,上游实际消耗无法入账)。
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
        // A 路续写:上游响应只含续写段,权威块与 display 口径必须一致——
        // 把 seed 前缀拼进首个 Text 块(无 Text 块则前插),seal 落盘的才是
        // 模型实际输出的完整文本。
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

/// Resolve the selected account credential immediately before dispatch.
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
        // 逐块留痕：哪个调用坏了、是 Null 参数还是悬挂身份、当时的 stop_reason。
        // gate 层（finalize）已有 args-head 级日志，这里是 wire 无关的兜底视图，
        // 两条日志对起来即可定性上游形态（BUG-2026-11-15-01 系列排查埋点）。
        for block in &message.content {
            let ContentBlock::ToolUse { id, name, input } = block else {
                continue;
            };
            let hanging = block.is_hanging_tool_use();
            if hanging || input.is_null() {
                // 显式 target 路由进 qaqh-gate.log（daemon 按 target 前缀分流），
                // 与 gate 侧 args-head 日志同文件对读。
                log::warn!(
                    target: "qaqh_gate::provider_classify",
                    "[provider] corrupt tool call at classify (id={id:?}, name={name:?}, \
                     hanging={hanging}, input_null={}, stop_reason={stop_reason:?})",
                    input.is_null(),
                );
            }
        }
        // stop_reason 已经说明真正的死因时如实转述：参数截断最常见的触发是
        // 输出 token 预算在参数流中途耗尽（thinking + 大补丁参数），与「上游
        // 参数流损坏」的处置完全不同——前者该调大预算或缩减参数，后者才需要
        // 查代理/网络。用户看到的文本要指向正确的排查方向。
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

/// 首末产出碎片的跨度(毫秒)。从未产出 → `None`;产出全在同一瞬间
/// (端点单 chunk 冲刷)→ `0`,消费方据此如实判定"窗口测不出",不得伪造分母。
fn output_window_ms(first: Option<Instant>, last: Option<Instant>) -> Option<u64> {
    match (first, last) {
        (Some(first), Some(last)) => Some(last.saturating_duration_since(first).as_millis() as u64),
        _ => None,
    }
}
