
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::StreamExt;
use crate::{
    Anthropic, ChatRequest, Error as SdkError, Message as WireMessage, ModelAdapter, ContentPart,
    ProviderState, ProviderStateFormat, Reasoning as WireReasoning, ReasoningConfig, ReasoningMode,
    RequestOptions, ToolSpec, TransportConfig, Usage as WireUsage,
    stream::StreamEvent as SdkEvent, usage,
};
use qaqh_tool_core::model::{Message, Role};
use qaqh_config_schema::provider::{CacheUsageSemantics, ProviderUsage};
use qaqh_tool_core::ToolDef;
use reqwest::header::{HeaderName, HeaderValue};

use super::sdk_common::{
    CancelWatch, Outcome, REQUEST_TOTAL_TIMEOUT, RetryHub, StreamState, ToolCallAnnouncer,
    adopt_identity, apply_management_headers, empty_stream_backoff, insert_header,
    log_and_emit_sdk_error, roomy_response_limits, sdk_retry_policy, tool_names_by_id,
    tool_result_name,
};
use super::transport::{RetryPolicy as GateRetryPolicy, SseTrace, is_cancelled};
use crate::gateway::{
    ProviderConfig, StreamEvent, is_kimi_endpoint, is_native_exclusive_messages_endpoint,
};
use super::usage_semantics::{self as semantics, Scope};

fn build_anthropic_url(base_url: &str, anthropic_path: Option<&str>) -> String {
    if let Some(path) = anthropic_path {
        if path.starts_with("http") {
            return path.to_string();
        }
        let base = base_url.trim_end_matches('/');
        return format!("{}{}", base, path);
    }
    let base = base_url.trim_end_matches('/');

    if base.ends_with("/messages") {
        return base.to_string();
    }

    if base.ends_with("/v1") {
        return format!("{base}/messages");
    }
    format!("{base}/v1/messages")
}

fn sdk_base_url(full_url: &str) -> String {
    full_url
        .trim_end()
        .trim_end_matches("/messages")
        .to_string()
}

fn map_anthropic_stop_reason(s: &str) -> String {
    match s {
        "end_turn" => "stop".to_string(),
        "tool_use" => "tool_calls".to_string(),
        "max_tokens" => "length".to_string(),
        _ => s.to_string(),
    }
}

fn thinking_budget(effort: &str, large: bool) -> u32 {
    if large {
        match effort {
            "low" => 16384,
            "medium" => 32768,
            "high" => 65536,
            "xhigh" => 81920,
            "max" => 96000,

            "ultra" => 96000,
            _ => 32768,
        }
    } else {
        match effort {
            "low" => 1024,
            "medium" => 2048,
            "high" => 4096,
            "xhigh" => 8192,
            "max" => 16384,
            "ultra" => 16384,
            _ => 4096,
        }
    }
}

fn extract_text(content: &[ContentPart]) -> Option<String> {
    let mut out = String::new();
    for b in content {
        if let ContentPart::Text { text, .. } = b {
            out.push_str(text);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn is_qwen4_max_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    let tail = m.rsplit('/').next().unwrap_or(m.as_str());
    tail == "qwen4-max" || tail.starts_with("qwen4-max-")
}

fn is_qwen4_max_thinking_optimization(provider: &ProviderConfig, model: &str) -> bool {
    provider.qwen4_max_thinking_optimization && is_qwen4_max_model(model)
}

fn is_valid_anthropic_thinking_item(item: &serde_json::Value) -> bool {
    match item.get("type").and_then(serde_json::Value::as_str) {
        Some("thinking") => item
            .get("signature")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        Some("redacted_thinking") => item
            .get("data")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        _ => false,
    }
}

fn extract_anthropic_thinking_items(message: &WireMessage) -> Vec<serde_json::Value> {
    message
        .parts
        .iter()
        .filter_map(|part| match part {
            ContentPart::Reasoning(reasoning) => reasoning
                .state
                .as_ref()
                .filter(|state| state.format == ProviderStateFormat::AnthropicMessages)
                .map(|state| &state.data)
                .filter(|data| is_valid_anthropic_thinking_item(data))
                .cloned(),
            _ => None,
        })
        .collect()
}

fn part_from_anthropic_thinking_item(item: &serde_json::Value) -> Option<ContentPart> {
    if !is_valid_anthropic_thinking_item(item) {
        return None;
    }
    let kind = item.get("type").and_then(serde_json::Value::as_str)?;
    let (rk, text) = match kind {
        "thinking" => {
            let text = item
                .get("thinking")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            let rk = if text.as_deref().is_some_and(|t| !t.is_empty()) {
                crate::ReasoningKind::Text
            } else {
                crate::ReasoningKind::Encrypted
            };
            (rk, text)
        }
        "redacted_thinking" => (crate::ReasoningKind::Redacted, None),
        _ => return None,
    };
    Some(ContentPart::Reasoning(WireReasoning {
        kind: rk,
        summary: None,
        text,
        state: Some(ProviderState::new(
            ProviderStateFormat::AnthropicMessages,
            item.clone(),
        )),
    }))
}

#[cfg(test)]
pub(crate) fn project_messages(
    messages: Vec<Message>,
    image_index_base: usize,
) -> Vec<WireMessage> {
    project_messages_with_options(messages, image_index_base, false)
}

pub(crate) fn project_messages_with_options(
    messages: Vec<Message>,
    image_index_base: usize,
    qwen4_max_opt: bool,
) -> Vec<WireMessage> {
    let names = tool_names_by_id(&messages);
    let stale_boundary = super::sdk_common::stale_image_boundary(&messages);
    let mut system_parts: Vec<String> = Vec::new();
    let mut projected: Vec<WireMessage> = Vec::new();
    let mut img_idx = image_index_base;

    let mut in_head_system = true;

    for (msg_index, msg) in messages.iter().enumerate() {
        if !msg.role.is_system() {
            in_head_system = false;
        }
        match msg.role.clone() {
            Role::System | Role::Developer => {
                if let Some(t) = extract_text(&msg.parts) {
                    if in_head_system {
                        system_parts.push(t);
                    } else {

                        projected.push(WireMessage::new(crate::Role::User, vec![ContentPart::text(t)]));
                    }
                }
            }
            Role::User => {
                let mut parts: Vec<ContentPart> = Vec::new();
                for block in &msg.parts {
                    match block {
                        ContentPart::Text { text, .. } => {
                            if !text.is_empty() {
                                parts.push(ContentPart::text(text));
                            }
                        }
                        ContentPart::Image { mime_type, data } => {

                            parts.push(ContentPart::text(format!(
                                "[Image #{}: {}, ~{} bytes — call read_image(image_index={}) to view it yourself]",
                                img_idx, mime_type, data.len(), img_idx
                            )));
                            img_idx += 1;
                        }
                        ContentPart::ImageRef {
                            mime_type,
                            bytes_len,
                            ..
                        } => {

                            parts.push(ContentPart::text(format!(
                                "[Image #{}: {}, ~{bytes_len} bytes — call read_image(image_index={}) to view it yourself]",
                                img_idx, mime_type, img_idx
                            )));
                            img_idx += 1;
                        }
                        _ => {}
                    }
                }
                if parts.is_empty() {

                    log::warn!("anthropic: dropping user message with no convertible content");
                    continue;
                }
                projected.push(WireMessage::new(crate::Role::User, parts));
            }
            Role::Assistant => {
                let mut parts: Vec<ContentPart> = Vec::new();
                let mut has_opaque_thinking = false;
                for block in &msg.parts {
                    if let ContentPart::ServerItem(item) = block
                        && let Some(part) = part_from_anthropic_thinking_item(item.payload())
                    {
                        has_opaque_thinking = true;
                        parts.push(part);
                    }
                }
                for block in &msg.parts {
                    match block {
                        ContentPart::Text { text, .. } if !text.is_empty() => {
                            parts.push(ContentPart::text(text));
                        }
                        ContentPart::Reasoning(reasoning)
                            if !has_opaque_thinking && !qwen4_max_opt =>
                        {
                            let Some(thinking) = reasoning.display_text() else {
                                continue;
                            };
                            if thinking.is_empty() {
                                continue;
                            }
                            let mut r = WireReasoning::text(thinking);
                            r.state = Some(ProviderState::new(
                                ProviderStateFormat::AnthropicMessages,
                                serde_json::json!({"type": "thinking", "thinking": thinking}),
                            ));
                            parts.push(ContentPart::Reasoning(r));
                        }
                        ContentPart::ToolCall(call) => parts.push(ContentPart::ToolCall(call.clone())),
                        _ => {}
                    }
                }
                if !parts.is_empty() {
                    projected.push(WireMessage::new(crate::Role::Assistant, parts));
                }
            }
            Role::Tool => {

                let stale = stale_boundary.is_some_and(|boundary| msg_index < boundary);
                let mut dropped = 0usize;

                let ref_count = msg
                    .parts
                    .iter()
                    .filter(|b| matches!(b, ContentPart::ImageRef { .. }))
                    .count();
                let mut skip_inline = ref_count;
                let mut parts: Vec<ContentPart> = Vec::new();
                let mut last_result: Option<usize> = None;
                for block in &msg.parts {
                    match block {
                        ContentPart::ToolResult {
                            tool_use_id,
                            name,
                            result,
                        } => {
                            let resolved = name
                                .clone()
                                .filter(|name| !name.is_empty())
                                .unwrap_or_else(|| {
                                    tool_result_name(&names, msg.name.as_deref(), tool_use_id)
                                });
                            let mut result = result.clone();
                            let skip = skip_inline.min(result.images.len());
                            if skip > 0 {
                                result.images.drain(..skip);
                                skip_inline -= skip;
                            }
                            if stale && !result.images.is_empty() {
                                dropped += result.images.len();
                                result.images.clear();
                            }
                            parts.push(ContentPart::ToolResult {
                                tool_use_id: tool_use_id.clone(),
                                name: Some(resolved),
                                result,
                            });
                            last_result = Some(parts.len() - 1);
                        }
                        ContentPart::Image { mime_type, data } => {
                            if skip_inline > 0 {
                                skip_inline -= 1;
                                continue;
                            }
                            if stale {
                                dropped += 1;
                                continue;
                            }
                            if let Some(idx) = last_result {
                                attach_image(&mut parts, idx, mime_type, data);
                            } else {
                                log::warn!(
                                    "[gate] orphan image block in tool message, dropped from anthropic request"
                                );
                            }
                        }
                        ContentPart::ImageRef {
                            sha256, mime_type, ..
                        } => {
                            if stale {
                                dropped += 1;
                                continue;
                            }

                            match qaqh_config_schema::image_store::load_image_b64(sha256, mime_type) {
                                Ok(data) => {
                                    if let Some(idx) = last_result {
                                        attach_image(&mut parts, idx, mime_type, &data);
                                    } else {
                                        log::warn!(
                                            "[gate] image ref without owning tool result, dropped"
                                        );
                                    }
                                }
                                Err(e) => log::warn!(
                                    "[gate] image {sha256} load failed, dropped from anthropic request: {e}"
                                ),
                            }
                        }
                        _ => {}
                    }
                }
                if dropped > 0
                    && let Some(ContentPart::ToolResult { result, .. }) = parts.last_mut()
                {
                    result.text.push('\n');
                    result.text.push_str(super::sdk_common::STALE_IMAGE_STUB);
                }
                if !parts.is_empty() {
                    projected.push(WireMessage::new(crate::Role::Tool, parts));
                }
            }
            _ => {}
        }
    }

    let mut out: Vec<WireMessage> = Vec::new();
    if !system_parts.is_empty() {
        out.push(WireMessage::system(system_parts.join("\n")));
    }
    out.extend(projected);
    out
}

fn attach_image(parts: &mut [ContentPart], idx: usize, mime_type: &str, data: &str) {
    if let Some(ContentPart::ToolResult { result, .. }) = parts.get_mut(idx) {
        result.images.push(qaqh_tool_core::ToolImage {
            mime_type: mime_type.to_string(),
            data: data.to_string(),
        });
    }
}

fn convert_tools(tools: Option<Vec<ToolDef>>) -> Vec<ToolSpec> {
    tools
        .unwrap_or_default()
        .into_iter()
        .map(|td| {
            ToolSpec::new(
                td.function.name,
                td.function.description,
                td.function.parameters,
            )
        })
        .collect()
}

fn build_adapter(
    provider: &ProviderConfig,
    model: &str,
    policy: &GateRetryPolicy,
) -> (crate::AnthropicMessages, Arc<RetryHub>) {
    let full = build_anthropic_url(&provider.base_url, provider.anthropic_path.as_deref());
    let mut transport = TransportConfig::default();
    transport.user_agent = HeaderValue::from_static(qaqh_config_schema::platform::QAQH_USER_AGENT);

    transport.header_policy =
        crate::HeaderPolicy::new().allow_override(HeaderName::from_static("authorization"));

    let hub = Arc::new(RetryHub::new(policy.max_retries));
    transport.audit_sink = Some(hub.clone());
    transport.audit_config = crate::AuditConfig {
        enabled: true,
        ..Default::default()
    };
    (
        Anthropic::messages(model)
            .api_key(provider.api_key.clone())
            .base_url(sdk_base_url(&full))
            .retry_policy(sdk_retry_policy(policy))
            .transport(transport),
        hub,
    )
}

fn build_options(
    provider: &ProviderConfig,
    user_id: Option<&str>,
    policy: &GateRetryPolicy,
) -> RequestOptions {
    let mut options = RequestOptions::new();
    options.idle_timeout = Some(policy.idle_timeout);
    options.timeout = Some(REQUEST_TOTAL_TIMEOUT);
    options.response_limits = roomy_response_limits();
    insert_header(
        &mut options,
        "Authorization",
        &format!("Bearer {}", provider.api_key),
    );
    apply_management_headers(provider, user_id, &mut options, true);
    options
}

fn usage_to_info(u: &WireUsage, scope: &Scope) -> ProviderUsage {
    let raw = u.raw.as_ref();
    let pick = |key: &str| -> Option<u32> {
        raw.and_then(|r| r.get(key))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
    };
    let uncached = pick("input_tokens")
        .or(u.input_tokens.map(|v| v as u32))
        .unwrap_or(0);
    let cached = pick("cache_read_input_tokens")
        .or(u.cache_read_tokens.map(|v| v as u32))
        .unwrap_or(0);
    let created = pick("cache_creation_input_tokens")
        .or(u.cache_write_tokens.map(|v| v as u32))
        .unwrap_or(0);
    let completion = pick("output_tokens")
        .or(u.output_tokens.map(|v| v as u32))
        .unwrap_or(0);

    let from_details_breakdown = raw.is_some_and(|r| {
        r.get("cache_read_input_tokens").is_none()
            && (r.pointer("/prompt_tokens_details/cached_tokens").is_some()
                || r.pointer("/input_tokens_details/cached_tokens").is_some())
    });
    let resolved = if from_details_breakdown {
        semantics::Resolved::Inclusive
    } else {
        scope.resolve(uncached, created, cached)
    };
    let (miss, hit) = semantics::split(resolved, uncached, created, cached);
    let pt = hit.saturating_add(miss);

    let reported = cached != 0
        || created != 0
        || raw.is_some_and(|r| {
            r.get("cache_read_input_tokens").is_some()
                || r.get("cache_creation_input_tokens").is_some()
        })
        || u.cache_read_tokens.is_some()
        || u.cache_write_tokens.is_some();
    usage::normalize(
        usage::UsageSeed {
            prompt_tokens: pt,
            completion_tokens: completion,
            total_tokens: None,
            cache_hit_tokens: hit,
            cache_miss_tokens: miss,
            cache_reported: reported,
            reasoning_tokens: u.reasoning_tokens.unwrap_or(0) as u32,
        },
        raw,
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_sdk_stream(
    adapter: &crate::AnthropicMessages,
    request: &ChatRequest,
    options: &RequestOptions,
    usage_scope: &Scope,
    api_key: &str,
    hub: &RetryHub,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Outcome {

    let watch = CancelWatch::start(cancel);
    let mut options = options.clone();
    options.cancellation = Some(watch.token().clone());
    consume(
        adapter,
        request,
        &options,
        usage_scope,
        api_key,
        hub,
        cancel,
        on_event,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn consume(
    adapter: &crate::AnthropicMessages,
    request: &ChatRequest,
    options: &RequestOptions,
    usage_scope: &Scope,
    api_key: &str,
    hub: &RetryHub,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Outcome {
    let mut stream = match adapter.stream_with(request, options).await {
        Ok(s) => s,
        Err(e) => {
            hub.drain(&mut *on_event);
            if matches!(e, SdkError::Cancelled) {
                return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
            }
            let msg = log_and_emit_sdk_error("Anthropic", &e, api_key, on_event);
            return Outcome::Fatal(anyhow::anyhow!("{msg}"));
        }
    };
    hub.drain(&mut *on_event);

    let mut state = StreamState::new();

    let mut announcer = ToolCallAnnouncer::default();

    let mut interrupted: Option<String> = None;

    loop {
        if is_cancelled(cancel) {
            return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
        }
        let Some(next) = stream.next().await else {
            break;
        };
        hub.drain(&mut *on_event);
        match next {
            Ok(SdkEvent::NativeToolProgress { .. } | SdkEvent::NativeToolCompleted { .. }) => {
                return Outcome::Fatal(anyhow::anyhow!(
                    "native tool events are unsupported on Messages"
                ));
            }
            Ok(SdkEvent::Start { .. }) => {}
            Ok(SdkEvent::TextDelta { text }) => {
                if !text.is_empty() {
                    state.text.push_str(&text);
                    on_event(StreamEvent::ContentDelta(text));
                }
            }
            Ok(SdkEvent::ReasoningDelta { kind, text }) => {
                let kind = kind;
                if !text.is_empty() && state.push_reasoning(kind, &text) {
                    on_event(StreamEvent::ReasoningDelta { kind, text });
                }
            }
            Ok(SdkEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            }) => {
                let entry = state
                    .tools
                    .entry(index)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));

                adopt_identity(&mut entry.0, id.as_deref());
                adopt_identity(&mut entry.1, name.as_deref());
                if !arguments_delta.is_empty() {
                    entry.2.push_str(&arguments_delta);
                }
                announcer.announce(&state.tools, index, on_event);
            }
            Ok(SdkEvent::ToolCallProgress {
                index,
                id,
                name,
                arguments_so_far,
            }) => {

                let entry = state
                    .tools
                    .entry(index)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));
                adopt_identity(&mut entry.0, id.as_deref());
                adopt_identity(&mut entry.1, name.as_deref());

                if arguments_so_far.len() > entry.2.len() {
                    entry.2 = arguments_so_far;
                }
                announcer.announce(&state.tools, index, on_event);
            }
            Ok(SdkEvent::ServerToolStatus { .. }) => {}
            Ok(SdkEvent::Usage { usage }) => {
                let u = usage_to_info(&usage, usage_scope);
                state.usage = Some(u.clone());
                on_event(StreamEvent::UsageUpdate(u));
            }
            Ok(SdkEvent::Retry { .. }) => {}
            Ok(SdkEvent::Retrying {
                attempt,
                max_attempts,
                delay,
                reason,
            }) => {
                on_event(StreamEvent::Retrying {
                    attempt,
                    max_retries: max_attempts,
                    delay_secs: delay.as_secs(),
                    error: reason,
                });
            }
            Ok(SdkEvent::Error { error }) => {
                on_event(StreamEvent::Error {
                    kind: error.kind,
                    message: error.message.clone(),
                });
                interrupted = Some(error.message);
                break;
            }
            Ok(SdkEvent::Done {
                response,
                finish_reason,
            }) => {

                let Some(fr) = finish_reason else {
                    interrupted = Some("upstream closed stream before terminal event".to_string());
                    break;
                };
                state.stop = Some(map_anthropic_stop_reason(&fr));

                if let Some(usage) = response.usage.as_ref() {
                    let u = usage_to_info(usage, usage_scope);
                    state.usage = Some(u);
                }

                state.opaque_items = extract_anthropic_thinking_items(&response.message);
                reconcile_absent_tool_calls(&mut state.tools, &response.message);
                state.responded = true;
                break;
            }
            Err(e) => {
                if matches!(e, SdkError::Cancelled) {
                    return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
                }

                on_event(StreamEvent::Error {
                    kind: e.kind(),
                    message: e.to_string(),
                });
                interrupted = Some(e.to_string());
                break;
            }
        }
    }

    if state.responded {
        state.finalize(true, on_event);
        return Outcome::Completed;
    }
    if state.had_output() {

        let why = interrupted.unwrap_or_else(|| "upstream closed stream mid-content".to_string());
        log::warn!("Anthropic SSE interrupted mid-stream: {why}");
        return Outcome::Fatal(anyhow::anyhow!("{why}"));
    }
    if let Some(why) = interrupted {
        log::warn!("Anthropic stream ended with no content (will retry): {why}");
    }
    Outcome::EmptyStream
}

fn reconcile_absent_tool_calls(
    tools: &mut std::collections::HashMap<usize, (String, String, String)>,
    message: &WireMessage,
) {
    let known: std::collections::HashSet<String> = tools
        .values()
        .map(|(id, _, _)| id.clone())
        .filter(|id| !id.is_empty())
        .collect();
    let mut next_index = tools.keys().copied().max().map_or(0, |max| max + 1);
    for part in &message.parts {
        let ContentPart::ToolCall(call) = part else {
            continue;
        };
        if call.name.is_empty() {
            continue;
        }
        if let Some(id) = call.id.as_deref()
            && !id.is_empty()
            && known.contains(id)
        {
            continue;
        }
        let args = match &call.arguments {
            serde_json::Value::String(raw) => raw.clone(),
            serde_json::Value::Null => "{}".to_string(),
            other => other.to_string(),
        };
        tools.insert(
            next_index,
            (call.id.clone().unwrap_or_default(), call.name.clone(), args),
        );
        next_index += 1;
    }
}

fn valid_kimi_metadata_user_id(user_id: Option<&str>) -> Option<&str> {
    let sid = user_id.map(str::trim).filter(|s| !s.is_empty())?;
    (sid.len() <= 256).then_some(sid)
}

fn apply_kimi_metadata(request: &mut ChatRequest, provider: &ProviderConfig, user_id: Option<&str>) {
    if is_kimi_endpoint(&provider.base_url)
        && let Some(sid) = valid_kimi_metadata_user_id(user_id)
    {
        request.extra_body.insert(
            "metadata".to_string(),
            serde_json::json!({ "user_id": sid }),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn build_messages_request(
    provider: &ProviderConfig,
    model: &str,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
) -> anyhow::Result<ChatRequest> {
    let kimi = is_kimi_endpoint(&provider.base_url);
    let qwen4_opt = is_qwen4_max_thinking_optimization(provider, model);
    let mut request = ChatRequest::new(project_messages_with_options(messages, 0, qwen4_opt));
    request.tools = convert_tools(tools);
    // Kimi Messages ignores block-level cache_control; use top-level 1h TTL instead.
    request.prompt_cache = if kimi { false } else { prompt_cache_enabled() };
    let effort_norm = crate::gateway::normalize_reasoning_effort(effort.as_deref());

    if kimi {
        request.extra_body.insert(
            "cache_control".to_string(),
            serde_json::json!({ "type": "ephemeral", "ttl": "1h" }),
        );
        if let Some(e) = effort_norm.as_deref() {
            request.extra_body.insert(
                "output_config".to_string(),
                serde_json::json!({ "effort": e }),
            );
        }
    } else if provider.supports_thinking {
        if let Some(e) = effort_norm.as_deref() {
            let budget = thinking_budget(e, provider.thinking_budget_large);
            anyhow::ensure!(
                max_tokens >= budget + 1024,
                "model {model}: configured max_tokens {max_tokens} is below the thinking budget \
                 requirement {} (effort {e:?}); raise the model's max_output_tokens in providers.toml \
                 or lower the reasoning effort",
                budget + 1024
            );
            let mut cfg = ReasoningConfig::new()
                .mode(ReasoningMode::Enabled)
                .budget_tokens(budget);
            if qwen4_opt {
                cfg = cfg.include_text(true);
            }
            request.reasoning = Some(cfg);
        } else if qwen4_opt {
            anyhow::ensure!(
                max_tokens >= 2048,
                "model {model}: configured max_tokens {max_tokens} is below 2048 required for \
                 qwen4-max thinking optimization"
            );
            let budget = thinking_budget("medium", provider.thinking_budget_large)
                .min(max_tokens.saturating_sub(1024))
                .max(1024);
            request.reasoning = Some(
                ReasoningConfig::new()
                    .mode(ReasoningMode::Enabled)
                    .budget_tokens(budget)
                    .include_text(true),
            );
        }
    }
    request.max_output_tokens = Some(max_tokens);
    Ok(request)
}

#[allow(clippy::too_many_arguments)]
pub async fn chat_stream_messages(
    provider: &ProviderConfig,
    model: &str,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
    deferred_tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {
    let mut request =
        build_messages_request(provider, model, messages, tools, max_tokens, effort)?;
    apply_kimi_metadata(&mut request, provider, user_id.as_deref());
    request.deferred_tools_mode = provider.deferred_tools_mode;
    if provider.deferred_tools_mode
        == qaqh_config_schema::provider::DeferredToolsMode::MessagesToolReference
    {
        request.deferred_tools = convert_tools(deferred_tools);
    } else if deferred_tools.as_ref().is_some_and(|list| !list.is_empty()) {
        return Err(anyhow::anyhow!(
            "deferred_tools provided for messages wire with incompatible mode {:?}",
            provider.deferred_tools_mode
        ));
    }

    let policy = GateRetryPolicy::from_spec(provider.retry.as_ref());
    let (adapter, hub) = build_adapter(provider, model, &policy);
    let options = build_options(provider, user_id.as_deref(), &policy);
    let usage_scope = usage_scope(provider, model, user_id.as_deref());

    let mut attempt = 0u32;
    loop {
        attempt += 1;
        if is_cancelled(cancel) {
            return Err(anyhow::anyhow!("cancelled by user"));
        }
        let mut trace = SseTrace::from_env();
        let mut traced = |event: StreamEvent| {
            trace.record(&event);
            on_event(event)
        };
        match run_sdk_stream(
            &adapter,
            &request,
            &options,
            &usage_scope,
            &provider.api_key,
            &hub,
            cancel,
            &mut traced,
        )
        .await
        {
            Outcome::Completed => return Ok(()),
            Outcome::Fatal(e) => return Err(e),
            Outcome::EmptyStream => {
                empty_stream_backoff(
                    attempt,
                    &policy,
                    "upstream closed stream before any content",
                    cancel,
                    on_event,
                )
                .await?;
            }
        }
    }
}

fn prompt_cache_enabled() -> bool {
    std::env::var("QAQH_ENABLE_PROMPT_CACHING")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn usage_scope(provider: &ProviderConfig, model: &str, user_id: Option<&str>) -> Scope {
    let key = user_id
        .map(str::trim)
        .filter(|sid| !sid.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}|{model}", provider.base_url.trim().trim_end_matches('/')));
    let declared = match provider.cache_usage_semantics {
        CacheUsageSemantics::Auto
            if is_native_exclusive_messages_endpoint(&provider.base_url) =>
        {
            CacheUsageSemantics::Exclusive
        }
        other => other,
    };
    Scope::new(declared, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Protocol, normalize};

    fn qa_msg(role: &str, content: Vec<ContentPart>) -> Message {
        Message::new(Role::from_name(role), content)
    }

    fn normalized(request: &ChatRequest) -> crate::NormalizedChat {
        normalize(request, Protocol::AnthropicMessages)
            .expect("normalize")
            .0
    }

    fn wire_tool_call(id: Option<&str>, name: &str, arguments: serde_json::Value) -> ContentPart {
        ContentPart::ToolCall(qaqh_tool_core::model::ToolCall {
            id: id.map(str::to_string),
            name: name.to_string(),
            arguments,
            provider_state: None,
        })
    }

    #[test]
    fn reconcile_adds_tool_calls_absent_from_the_event_stream() {
        let mut tools = std::collections::HashMap::new();
        tools.insert(
            0usize,
            (
                "call_streamed".to_string(),
                "grep".to_string(),
                r#"{"pattern":"a"}"#.to_string(),
            ),
        );
        let message = WireMessage::new(
            crate::Role::Assistant,
            vec![
                ContentPart::text("narration"),

                wire_tool_call(
                    Some("call_streamed"),
                    "grep",
                    serde_json::json!({"pattern":"a"}),
                ),

                wire_tool_call(
                    Some("call_oneshot"),
                    "grep",
                    serde_json::json!({"pattern":"b"}),
                ),

                wire_tool_call(None, "exec", serde_json::json!({"command":"ls"})),

                wire_tool_call(Some("call_nameless"), "", serde_json::json!({})),
            ],
        );
        reconcile_absent_tool_calls(&mut tools, &message);
        assert_eq!(tools.len(), 3, "无名条目丢弃，缺席条目补齐: {tools:?}");
        let oneshot = tools
            .values()
            .find(|(id, _, _)| id == "call_oneshot")
            .expect("oneshot");
        assert_eq!(oneshot.1, "grep");
        assert_eq!(oneshot.2, r#"{"pattern":"b"}"#);
        let anonymous = tools
            .values()
            .find(|(id, _, _)| id.is_empty())
            .expect("anonymous");
        assert_eq!(anonymous.1, "exec");
        assert_eq!(anonymous.2, r#"{"command":"ls"}"#);
    }

    #[test]
    fn reconcile_passes_unparseable_argument_text_through_verbatim() {
        let mut tools = std::collections::HashMap::new();
        let doubled = r#"{"a":1}{"a":1}"#;
        let message = WireMessage::new(
            crate::Role::Assistant,
            vec![wire_tool_call(
                Some("call_x"),
                "grep",
                serde_json::Value::String(doubled.into()),
            )],
        );
        reconcile_absent_tool_calls(&mut tools, &message);
        let entry = tools.values().next().expect("entry");
        assert_eq!(entry.2, doubled);
    }

    #[test]
    fn url_and_base_join_follow_legacy_shape() {
        let full = build_anthropic_url("https://api.anthropic.com", None);
        assert_eq!(full, "https://api.anthropic.com/v1/messages");
        assert_eq!(
            sdk_base_url(&full),
            "https://api.anthropic.com/v1",
            "SDK adapter appends /messages"
        );
        let zcode = build_anthropic_url(
            "https://open.bigmodel.cn",
            Some("/api/anthropic/v1/messages"),
        );
        assert_eq!(zcode, "https://open.bigmodel.cn/api/anthropic/v1/messages");
        assert_eq!(
            build_anthropic_url("https://open.bigmodel.cn/api/anthropic/v1/messages", None),
            "https://open.bigmodel.cn/api/anthropic/v1/messages"
        );
        let abs = build_anthropic_url("ignored", Some("http://localhost:8080/v1/messages"));
        assert_eq!(abs, "http://localhost:8080/v1/messages");
    }

    #[test]
    fn anthropic_url_does_not_double_the_v1_segment() {
        let full = build_anthropic_url("https://api.anthropic.com/v1", None);
        assert_eq!(full, "https://api.anthropic.com/v1/messages");
        assert_eq!(sdk_base_url(&full), "https://api.anthropic.com/v1");

        assert_eq!(
            build_anthropic_url("https://api.anthropic.com", None),
            "https://api.anthropic.com/v1/messages"
        );

        assert_eq!(
            build_anthropic_url("https://gw.example.com/api/anthropic/v1/messages", None),
            "https://gw.example.com/api/anthropic/v1/messages"
        );
    }

    #[test]
    fn thinking_budget_tiers_match_legacy_table() {
        assert_eq!(thinking_budget("low", false), 1024);
        assert_eq!(thinking_budget("max", false), 16384);
        assert_eq!(thinking_budget("low", true), 16384);
        assert_eq!(thinking_budget("xhigh", true), 81920);
        assert_eq!(thinking_budget("max", true), 96000);
    }

    #[test]
    fn usage_counts_cached_input_from_raw() {
        let u = WireUsage {
            input_tokens: Some(481),
            output_tokens: Some(0),
            total_tokens: None,
            cache_read_tokens: Some(413_000),
            cache_write_tokens: Some(50),
            reasoning_tokens: None,
            raw: Some(serde_json::json!({
                "input_tokens": 481,
                "output_tokens": 0,
                "cache_creation_input_tokens": 50,
                "cache_read_input_tokens": 413_000
            })),
        };
        let scope = Scope::new(qaqh_config_schema::provider::CacheUsageSemantics::Exclusive, "test-exclusive");
        let info = usage_to_info(&u, &scope);
        assert_eq!(info.prompt_tokens, 481 + 413_000 + 50);
        assert_eq!(info.prompt_cache_hit_tokens, 413_000);
        assert_eq!(info.prompt_cache_miss_tokens, 481 + 50);
        assert_eq!(info.total_tokens, info.prompt_tokens);
        assert_eq!(info.cache_usage_reported, Some(true));
    }

    #[test]
    fn inclusive_endpoint_does_not_double_count_the_cached_prefix() {
        let u = WireUsage {
            input_tokens: Some(6_835),
            output_tokens: Some(4),
            total_tokens: None,
            cache_read_tokens: Some(6_144),
            cache_write_tokens: None,
            reasoning_tokens: None,
            raw: Some(serde_json::json!({
                "input_tokens": 6_835,
                "output_tokens": 4,
                "cache_read_input_tokens": 6_144
            })),
        };
        let inclusive = Scope::new(qaqh_config_schema::provider::CacheUsageSemantics::Inclusive, "test-inclusive");
        let info = usage_to_info(&u, &inclusive);
        assert_eq!(info.prompt_tokens, 6_835, "总输入不再叠加命中量");
        assert_eq!(info.prompt_cache_hit_tokens, 6_144, "命中数两种口径一致");
        assert_eq!(info.prompt_cache_miss_tokens, 691);
        let rate = f64::from(info.prompt_cache_hit_tokens) / f64::from(info.prompt_tokens);
        assert!((rate - 0.899).abs() < 0.001, "命中率 {rate}");

        let exclusive = Scope::new(qaqh_config_schema::provider::CacheUsageSemantics::Exclusive, "test-inclusive");
        let doubled = usage_to_info(&u, &exclusive);
        assert_eq!(doubled.prompt_tokens, 6_835 + 6_144);
        assert_eq!(doubled.prompt_cache_miss_tokens, 6_835);
    }

    #[test]
    fn native_exclusive_endpoints_never_mis_latch_on_cold_misses() {
        let make_wire = |input: u64, cache_read: u64| WireUsage {
            input_tokens: Some(input),
            output_tokens: Some(10),
            total_tokens: None,
            cache_read_tokens: Some(cache_read),
            cache_write_tokens: Some(0),
            reasoning_tokens: None,
            raw: Some(serde_json::json!({
                "input_tokens": input,
                "output_tokens": 10,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": cache_read
            })),
        };

        for base_url in [
            "https://token-plan.maas.qianwenaiapi.com/apps/anthropic",
            "https://maas.qianwenaiapi.com/apps/anthropic",
            "https://api.anthropic.com",
            "https://dashscope.aliyuncs.com/apps/anthropic",
        ] {
            let provider = ProviderConfig::messages(base_url, "k", "qwen3.8-flash", None);
            let scope = usage_scope(&provider, "qwen3.8-flash", Some("ses_repro_qwen"));

            let miss1 = usage_to_info(&make_wire(379_274, 896), &scope);
            let miss2 = usage_to_info(&make_wire(379_334, 896), &scope);
            assert_eq!(miss1.prompt_tokens, 379_274 + 896);
            assert_eq!(miss2.prompt_tokens, 379_334 + 896);

            let warm = usage_to_info(&make_wire(713, 380_000), &scope);
            assert_eq!(
                warm.prompt_tokens,
                380_713,
                "{base_url} 必须保持 exclusive，不得将后续命中请求塌缩为单次未命中增量"
            );
            assert_eq!(warm.prompt_cache_hit_tokens, 380_000);
            assert_eq!(warm.prompt_cache_miss_tokens, 713);
        }

        let mut overridden = ProviderConfig::messages(
            "https://token-plan.maas.qianwenaiapi.com/apps/anthropic",
            "k",
            "m",
            None,
        );
        overridden.cache_usage_semantics = CacheUsageSemantics::Inclusive;
        let scope = usage_scope(&overridden, "m", Some("ses_explicit_override"));
        let info = usage_to_info(&make_wire(6_835, 6_144), &scope);
        assert_eq!(info.prompt_tokens, 6_835);
        assert_eq!(info.prompt_cache_hit_tokens, 6_144);
    }

    #[test]
    fn tool_image_inline_and_ref_are_projected_once() {
        let b64 = "Zm9vYmFy";
        let sha =
            qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
        let result = qaqh_tool_core::ToolOutputPayload::ok("image attached")
            .with_image("image/png", b64);
        let msgs = vec![
            Message::user("look"),
            qa_msg(
                "assistant",
                vec![ContentPart::tool_use("toolu_1", "read_image", serde_json::json!({"path": "a.png"}))],
            ),
            qa_msg(
                "tool",
                vec![
                    ContentPart::ToolResult {
                        tool_use_id: "toolu_1".into(),
                        name: None,
                        result,
                    },
                    ContentPart::ImageRef {
                        sha256: sha,
                        mime_type: "image/png".into(),
                        bytes_len: b64.len(),
                    },
                ],
            ),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);
        let tool_msg = norm
            .messages
            .iter()
            .find(|m| m.role == crate::ExternalRole::Tool)
            .expect("tool message");
        let ContentPart::ToolResult { result: tr, .. } = &tool_msg.parts[0] else {
            panic!("expected tool result part");
        };
        let images: Vec<_> = tr
            .images
            .iter()
            .filter(|p| matches!(p, qaqh_tool_core::ToolImage { .. }))
            .collect();
        assert_eq!(images.len(), 1, "同一张图只应投影一次");
    }

    #[test]
    fn stale_tool_images_are_stubbed_across_user_boundary() {
        let _guard = crate::sdk_common::test_support::DataDirGuard::acquire();
        let b64 = "Zm9vYmFy";
        let sha =
            qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
        let image_blocks = |id: &str| {
            vec![
                ContentPart::ToolResult {
                    tool_use_id: id.into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("image attached"),
                },
                ContentPart::ImageRef {
                    sha256: sha.clone(),
                    mime_type: "image/png".into(),
                    bytes_len: b64.len(),
                },
            ]
        };
        let tool_use = |id: &str| {
            vec![ContentPart::tool_use(id.to_string(), "read_image", serde_json::json!({"path": "a.png"}))]
        };
        let msgs = vec![
            Message::user("round 1"),
            qa_msg("assistant", tool_use("toolu_1")),
            qa_msg("tool", image_blocks("toolu_1")),
            Message::user("round 2"),
            qa_msg("assistant", tool_use("toolu_2")),
            qa_msg("tool", image_blocks("toolu_2")),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);
        let tool_msgs: Vec<_> = norm
            .messages
            .iter()
            .filter(|m| m.role == crate::ExternalRole::Tool)
            .collect();
        assert_eq!(tool_msgs.len(), 2);

        let ContentPart::ToolResult { result: stale, .. } = &tool_msgs[0].parts[0] else {
            panic!("expected tool result part");
        };
        assert!(
            stale
                .images
                .iter()
                .all(|p| !matches!(p, qaqh_tool_core::ToolImage { .. })),
            "stale 工具图不得重发像素"
        );
        assert!(
            stale.text.contains("image removed from replay"),
            "stale 工具结果必须带说明行，实际: {}",
            stale.text
        );

        let ContentPart::ToolResult { result: fresh, .. } = &tool_msgs[1].parts[0] else {
            panic!("expected tool result part");
        };
        let images = fresh
            .images
            .iter()
            .filter(|p| matches!(p, qaqh_tool_core::ToolImage { .. }))
            .count();
        assert_eq!(images, 1, "当轮工具图必须投影");
        assert!(
            !fresh.text.contains("image removed from replay"),
            "当轮工具结果不得带说明行"
        );
    }

    #[test]
    fn tool_images_without_user_boundary_are_kept() {
        let _guard = crate::sdk_common::test_support::DataDirGuard::acquire();
        let b64 = "Zm9vYmFy";
        let sha =
            qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
        let msgs = vec![
            qa_msg(
                "assistant",
                vec![ContentPart::tool_use("toolu_1", "read_image", serde_json::json!({"path": "a.png"}))],
            ),
            qa_msg(
                "tool",
                vec![
                    ContentPart::ToolResult {
                        tool_use_id: "toolu_1".into(),
                        name: None,
                        result: qaqh_tool_core::ToolOutputPayload::ok("image attached"),
                    },
                    ContentPart::ImageRef {
                        sha256: sha,
                        mime_type: "image/png".into(),
                        bytes_len: b64.len(),
                    },
                ],
            ),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);
        let tool_msg = norm
            .messages
            .iter()
            .find(|m| m.role == crate::ExternalRole::Tool)
            .expect("tool message");
        let ContentPart::ToolResult { result: tr, .. } = &tool_msg.parts[0] else {
            panic!("expected tool result part");
        };
        assert_eq!(
            tr.images
                .iter()
                .filter(|p| matches!(p, qaqh_tool_core::ToolImage { .. }))
                .count(),
            1,
            "无 user 边界时保守保留像素"
        );
    }

    #[test]
    fn empty_user_message_is_dropped() {
        let msgs = vec![
            qa_msg(
                "user",
                vec![ContentPart::Text { text: String::new(), provider_state: None }],
            ),
            Message::user("real"),
        ];
        let projected = project_messages(msgs, 0);
        assert_eq!(projected.len(), 1);
    }

    #[test]
    fn system_is_top_level_joined_and_developer_included() {
        let msgs = vec![
            Message::system("base"),
            Message::developer("catalog"),
            Message::user("hi"),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);
        assert_eq!(norm.system.as_deref(), Some("base\ncatalog"));
        assert!(
            !norm
                .messages
                .iter()
                .any(|m| m.role == crate::ExternalRole::System)
        );
    }

    #[test]
    fn mid_history_system_projects_in_place_as_user() {
        let notice = "<qaqh_exec_session_terminal exec_session_id=\"x\">done</qaqh_exec_session_terminal>";
        let msgs = vec![
            Message::system("stable prompt"),
            Message::user("hi"),
            qa_msg("assistant", vec![ContentPart::text("report")]),
            qa_msg("system", vec![ContentPart::text(notice)]),
            qa_msg("developer", vec![ContentPart::text("plain mid notice")]),
        ];
        let projected = project_messages(msgs, 0);
        assert_eq!(
            projected.len(),
            5,
            "system + user + assistant + 两条中段通知原位 user"
        );
        assert_eq!(projected[0].role, crate::Role::System);
        let ContentPart::Text { text, .. } = &projected[0].parts[0] else {
            panic!("top entry must be system text");
        };
        assert_eq!(text, "stable prompt", "top system must stay byte-stable");
        let last = projected.last().expect("tail entry");
        assert_eq!(
            last.role,
            crate::Role::User,
            "无 marker 的中段 developer 也原位 user"
        );
        let ContentPart::Text { text, .. } = &last.parts[0] else {
            panic!("notice must project as user text");
        };
        assert_eq!(text, "plain mid notice");

        let norm = normalized(&ChatRequest::new(projected));
        assert_eq!(norm.system.as_deref(), Some("stable prompt"));
        assert_eq!(
            norm.messages.last().map(|m| &m.role),
            Some(&crate::ExternalRole::User)
        );
    }

    #[test]
    fn assistant_reasoning_carries_anthropic_replay_state() {
        let msgs = vec![
            Message::user("think"),
            qa_msg(
                "assistant",
                vec![
                    ContentPart::reasoning_with_kind("hm hm".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text)),
                    ContentPart::text("done"),
                ],
            ),
        ];
        let projected = project_messages(msgs, 0);
        let assistant = &projected[1];
        let ContentPart::Reasoning(r) = &assistant.parts[0] else {
            panic!("expected reasoning part");
        };
        let state = r.state.as_ref().expect("replay state");
        assert_eq!(state.format, ProviderStateFormat::AnthropicMessages);
        assert_eq!(state.data["type"], "thinking");
        assert_eq!(state.data["thinking"], "hm hm");
    }

    #[test]
    fn tool_results_paired_and_alternation_holds_after_normalize() {
        let msgs = vec![
            Message::user("run two commands"),
            qa_msg(
                "assistant",
                vec![
                    ContentPart::tool_use("toolu_1", "exec", serde_json::json!({ "command": "x" })),
                    ContentPart::tool_use("toolu_2", "exec", serde_json::json!({ "command": "y" })),
                ],
            ),
            qa_msg(
                "tool",
                vec![ContentPart::ToolResult {
                    tool_use_id: "toolu_1".into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("ran1"),
                }],
            ),
            qa_msg(
                "tool",
                vec![ContentPart::ToolResult {
                    tool_use_id: "toolu_2".into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("ran2"),
                }],
            ),
            qa_msg(
                "user",
                vec![ContentPart::text(
                    "[workspace-changes] app.py is now empty",
                )],
            ),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);

        let trs: Vec<_> = norm
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter(|p| matches!(p, ContentPart::ToolResult { result: _, .. }))
            .collect();
        assert_eq!(trs.len(), 2);
    }

    #[test]
    fn nameless_tool_result_resolves_function_name() {
        let msgs = vec![
            Message::user("read it"),
            qa_msg(
                "assistant",
                vec![ContentPart::tool_use("toolu_9", "read", serde_json::json!({ "path": "a.txt" }))],
            ),
            qa_msg(
                "tool",
                vec![ContentPart::ToolResult {
                    tool_use_id: "toolu_9".into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("contents"),
                }],
            ),
        ];
        let request = ChatRequest::new(project_messages(msgs, 0));
        let norm = normalized(&request);
        let trs: Vec<(&str, Option<&str>, &qaqh_tool_core::ToolOutputPayload)> = norm
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                ContentPart::ToolResult {
                    tool_use_id,
                    name,
                    result,
                } => Some((tool_use_id.as_str(), name.as_deref(), result)),
                _ => None,
            })
            .collect();
        assert_eq!(trs.len(), 1, "tool result 不该被当作 orphan 丢弃");
        assert_eq!(trs[0].1, Some("read"), "name 必须回填成真实函数名");
        assert_eq!(trs[0].0, "toolu_9");
    }

    #[test]
    fn empty_assistant_call_id_is_assigned_by_sdk() {
        let msgs = vec![
            Message::user("run"),
            qa_msg(
                "assistant",
                vec![ContentPart::tool_use(String::new(), "exec", serde_json::json!({ "command": "ls" }))],
            ),
            qa_msg(
                "tool",
                vec![ContentPart::ToolResult {
                    tool_use_id: String::new(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("done"),
                }],
            ),
        ];
        let projected = project_messages(msgs, 0);

        let request = ChatRequest::new(projected);
        let norm = normalize(&request, Protocol::AnthropicMessages)
            .expect("空 id 不应触发 normalize 失败")
            .0;
        let trs: Vec<(&str, Option<&str>, &qaqh_tool_core::ToolOutputPayload)> = norm
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                ContentPart::ToolResult {
                    tool_use_id,
                    name,
                    result,
                } => Some((tool_use_id.as_str(), name.as_deref(), result)),
                _ => None,
            })
            .collect();
        assert_eq!(trs.len(), 1, "按 name 回填后仍应配对成功");
        assert!(
            !trs[0].0.is_empty(),
            "SDK 必须补一个非空 call id，实际：{:?}",
            trs[0].0
        );
    }

    #[test]
    fn tool_result_pairs_by_id_even_when_name_is_blank() {
        let mut call = qaqh_tool_core::model::ToolCall::new("lookup".to_string(), serde_json::json!({}));
        call.id = Some("call_1".to_string());
        let result = ContentPart::ToolResult {
            tool_use_id: "call_1".to_string(),
            name: Some(String::new()),
            result: qaqh_tool_core::ToolOutputPayload::ok("real output"),
        };
        let request = ChatRequest::new(vec![
            WireMessage::new(crate::Role::Assistant, vec![ContentPart::ToolCall(call)]),
            WireMessage::new(crate::Role::Tool, vec![result]),
        ]);
        let norm = normalize(&request, Protocol::AnthropicMessages)
            .expect("id 命中即应配对")
            .0;
        let trs: Vec<(&str, Option<&str>, &qaqh_tool_core::ToolOutputPayload)> = norm
            .messages
            .iter()
            .flat_map(|m| m.parts.iter())
            .filter_map(|p| match p {
                ContentPart::ToolResult {
                    tool_use_id,
                    name,
                    result,
                } => Some((tool_use_id.as_str(), name.as_deref(), result)),
                _ => None,
            })
            .collect();
        assert_eq!(trs.len(), 1, "name 为空不该导致 result 被丢弃");
        assert_eq!(trs[0].2.text, "real output", "真实输出必须保住");
    }

    #[test]
    fn retry_policy_maps_gate_knobs_to_sdk() {
        let gate = GateRetryPolicy::default();
        let sdk = sdk_retry_policy(&gate);
        assert_eq!(sdk.max_attempts, gate.max_retries);
        assert!(
            !sdk.require_idempotency_key,
            "harness 请求无 idempotency key"
        );
        assert_eq!(sdk.max_retry_after, gate.max_delay.saturating_mul(5));
    }

    #[test]
    fn qwen4_max_thinking_optimization_sets_display_summarized_and_guards_other_models() {
        let mut p = ProviderConfig::messages(
            "https://token-plan.maas.qianwenaiapi.com/apps/anthropic",
            "sk",
            "qwen4-max",
            None,
        );
        p.qwen4_max_thinking_optimization = true;

        let req = build_messages_request(
            &p,
            "qwen4-max",
            vec![Message::user("hi")],
            None,
            4096,
            Some("low".into()),
        )
        .expect("qwen4-max request");
        let r = req.reasoning.expect("thinking config");
        assert_eq!(r.mode, Some(ReasoningMode::Enabled));
        assert_eq!(r.include_text, Some(true));
        assert_eq!(r.budget_tokens, Some(1024));

        let no_effort_req = build_messages_request(
            &p,
            "qwen4-max",
            vec![Message::user("hi")],
            None,
            2048,
            None,
        )
        .expect("qwen4-max default effort");
        assert_eq!(
            no_effort_req.reasoning.as_ref().and_then(|r| r.include_text),
            Some(true)
        );
        assert_eq!(
            no_effort_req.reasoning.as_ref().and_then(|r| r.budget_tokens),
            Some(1024)
        );

        let other_model_req = build_messages_request(
            &p,
            "qwen3.5-plus",
            vec![Message::user("hi")],
            None,
            4096,
            Some("low".into()),
        )
        .expect("non-qwen4-max request");
        assert_eq!(
            other_model_req.reasoning.as_ref().and_then(|r| r.include_text),
            None,
            "非 qwen4-max 模型不得误发 display=summarized"
        );
    }

    #[test]
    fn anthropic_thinking_signature_extracts_replays_verbatim_and_skips_unsigned_summary() {
        let valid_wire = WireMessage::new(
            crate::Role::Assistant,
            vec![
                ContentPart::Reasoning(WireReasoning {
                    kind: crate::ReasoningKind::Text,
                    summary: None,
                    text: Some("摘要内容".into()),
                    state: Some(ProviderState::new(
                        ProviderStateFormat::AnthropicMessages,
                        serde_json::json!({
                            "type": "thinking",
                            "thinking": "摘要内容",
                            "signature": "enc_sig_xyz"
                        }),
                    )),
                }),
                ContentPart::Reasoning(WireReasoning {
                    kind: crate::ReasoningKind::Text,
                    summary: None,
                    text: Some("加密失败无签名".into()),
                    state: Some(ProviderState::new(
                        ProviderStateFormat::AnthropicMessages,
                        serde_json::json!({
                            "type": "thinking",
                            "thinking": "加密失败无签名",
                            "signature": ""
                        }),
                    )),
                }),
                ContentPart::Reasoning(WireReasoning {
                    kind: crate::ReasoningKind::Redacted,
                    summary: None,
                    text: None,
                    state: Some(ProviderState::new(
                        ProviderStateFormat::AnthropicMessages,
                        serde_json::json!({
                            "type": "redacted_thinking",
                            "data": "redacted_blob"
                        }),
                    )),
                }),
            ],
        );
        let extracted = extract_anthropic_thinking_items(&valid_wire);
        assert_eq!(extracted.len(), 2, "空 signature 必须过滤，保留签名块与 redacted 块");
        assert_eq!(extracted[0]["signature"], "enc_sig_xyz");
        assert_eq!(extracted[1]["type"], "redacted_thinking");

        let history = vec![
            Message::user("q1"),
            qa_msg(
                "assistant",
                vec![
                    ContentPart::ServerItem(crate::ServerItem::responses(extracted[0].clone())),
                    ContentPart::reasoning_with_kind("摘要内容".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Summary)),
                    ContentPart::text("a1"),
                ],
            ),
            Message::user("q2"),
            qa_msg(
                "assistant",
                vec![
                    ContentPart::reasoning_with_kind("仅摘要无密文".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Summary)),
                    ContentPart::text("a2"),
                ],
            ),
        ];
        let projected = project_messages_with_options(history, 0, true);
        let r1_parts = &projected[1].parts;
        assert_eq!(r1_parts.len(), 2, "有真实密文时不得从 Reasoning 块重复造假块");
        let ContentPart::Reasoning(r1) = &r1_parts[0] else {
            panic!("expected reasoning replay");
        };
        assert_eq!(
            r1.state.as_ref().map(|s| &s.data),
            Some(&extracted[0])
        );
        let r2_parts = &projected[3].parts;
        assert_eq!(
            r2_parts.len(),
            1,
            "qwen4-max 开启优化且缺失 signature 时不得用纯摘要伪造 thinking 回放"
        );
        assert!(matches!(r2_parts[0], ContentPart::Text { .. }));
    }

    #[test]
    fn kimi_messages_sets_top_level_1h_cache_output_config_and_metadata_user_id() {
        let p = ProviderConfig::messages(
            "https://api.moonshot.cn/anthropic",
            "sk-kimi-test",
            "kimi-k3.2-flash",
            None,
        );
        let mut req = build_messages_request(
            &p,
            "kimi-k3.2-flash",
            vec![Message::user("hi")],
            None,
            8192,
            Some("max".into()),
        )
        .expect("kimi max effort must not trip budget_tokens check");
        apply_kimi_metadata(&mut req, &p, Some("ses-kimi-01"));

        assert!(!req.prompt_cache, "Kimi 忽略块级 cache_control");
        assert!(req.reasoning.is_none(), "Kimi K3 使用 output_config.effort");
        assert_eq!(
            req.extra_body["cache_control"],
            serde_json::json!({ "type": "ephemeral", "ttl": "1h" })
        );
        assert_eq!(
            req.extra_body["output_config"],
            serde_json::json!({ "effort": "max" })
        );
        assert_eq!(
            req.extra_body["metadata"],
            serde_json::json!({ "user_id": "ses-kimi-01" })
        );

        let overlong = "x".repeat(257);
        let mut no_meta = build_messages_request(
            &p,
            "kimi-k3.2-flash",
            vec![Message::user("hi")],
            None,
            8192,
            None,
        )
        .expect("kimi no effort");
        apply_kimi_metadata(&mut no_meta, &p, Some(&overlong));
        assert!(!no_meta.extra_body.contains_key("output_config"));
        assert!(!no_meta.extra_body.contains_key("metadata"));

        let anthropic = ProviderConfig::messages(
            "https://api.anthropic.com",
            "sk-ant-test",
            "claude-sonnet-4-5",
            None,
        );
        let mut ant_req = build_messages_request(
            &anthropic,
            "claude-sonnet-4-5",
            vec![Message::user("hi")],
            None,
            8192,
            Some("high".into()),
        )
        .expect("anthropic request");
        apply_kimi_metadata(&mut ant_req, &anthropic, Some("ses-ant-01"));
        assert!(!ant_req.extra_body.contains_key("cache_control"));
        assert!(!ant_req.extra_body.contains_key("output_config"));
        assert!(!ant_req.extra_body.contains_key("metadata"));
        assert!(ant_req.reasoning.is_some());
    }
        }
