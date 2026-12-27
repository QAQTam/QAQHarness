
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::StreamExt;
use crate::{
    ChatRequest, EndpointAdapter, EndpointSpec, Error as SdkError, MaxTokensSemantics,
    Message as WireMessage, ModelAdapter, ContentPart, ProfileSelector, ProtocolSurface,
    ProviderProfile, ProviderRequestOptions, Reasoning as WireReasoning, ReasoningConfig,
    ReasoningMode, ReasoningReplayPolicy, RequestOptions, Role, ToolSpec, ThinkingRequestProfile,
    ToolCall as WireToolCall, Usage as WireUsage, stream::StreamEvent as SdkEvent, usage,
};
use qaqh_tool_core::model::Message;
use qaqh_config_schema::provider::{CacheTokenField, ThinkingParamMode, ProviderUsage};
use reqwest::header::HeaderValue;
use qaqh_tool_core::ToolDef;

use super::sdk_common::{
    CancelWatch, Outcome, REQUEST_TOTAL_TIMEOUT, RetryHub, StreamState, apply_management_headers,
    apply_openrouter_provider_body, empty_stream_backoff, insert_header, log_and_emit_sdk_error,
    roomy_response_limits, sdk_retry_policy, split_url, tool_names_by_id, tool_result_name,
    uuid_simple,
};
use super::transport::{RetryPolicy as GateRetryPolicy, SseTrace, is_cancelled};
use crate::gateway::{
    ProviderConfig, StreamEvent, clamp_effort_to_allowlist, normalize_reasoning_effort,
};

const MEDIA_ATTACHMENT_TEXT: &str = "Attached media from tool result:";

fn build_chat_url(base_url: &str, chat_path: Option<&str>) -> String {
    if let Some(path) = chat_path {
        if path.starts_with("http") {
            return path.to_string();
        }
        let base = base_url.trim_end_matches('/');
        return format!("{}{}", base, path);
    }
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{}/chat/completions", base)
    }
}

pub(crate) fn project_chat_messages(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    image_index_base: usize,
) -> Vec<WireMessage> {
    let names = tool_names_by_id(&messages);
    let stale_boundary = super::sdk_common::stale_image_boundary(&messages);
    let mut out: Vec<WireMessage> = Vec::new();
    let mut pending_media: Vec<WireMessage> = Vec::new();
    let mut synthetic_thinking_out_indices: Vec<usize> = Vec::new();
    let mut img_idx = image_index_base;

    let expected: Vec<(usize, String)> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role.is_assistant())
        .filter_map(|(i, m)| {
            let text: String = m
                .parts
                .iter()
                .filter_map(|b| match b {
                    ContentPart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("");
            (!text.is_empty()).then_some((i, text))
        })
        .collect();

    for (msg_index, msg) in messages.iter().enumerate() {
        if !msg.role.is_tool() && !pending_media.is_empty() {
            out.append(&mut pending_media);
        }
        match msg.role.clone() {
            Role::System | Role::Developer => {

                if let Some(tb) = msg.parts.iter().find_map(|b| match b {
                    ContentPart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                }) {
                    out.push(WireMessage::system(tb));
                }
            }
            Role::User => {
                let mut text_parts: Vec<String> = Vec::new();
                let mut image_refs: Vec<String> = Vec::new();
                for block in &msg.parts {
                    match block {
                        ContentPart::Text { text: t, .. } => text_parts.push(t.clone()),
                        ContentPart::Image { mime_type, data } => {
                            image_refs.push(format!(
                                "[Image #{img_idx}: {mime_type}, ~{} bytes — call read_image(image_index={img_idx}) to view it yourself]",
                                data.len()
                            ));
                            img_idx += 1;
                        }
                        ContentPart::ImageRef {
                            mime_type,
                            bytes_len,
                            ..
                        } => {
                            image_refs.push(format!(
                                "[Image #{img_idx}: {mime_type}, ~{bytes_len} bytes — call read_image(image_index={img_idx}) to view it yourself]"
                            ));
                            img_idx += 1;
                        }
                        _ => {}
                    }
                }
                let mut combined_text = text_parts.join("");
                if !image_refs.is_empty() {
                    if !combined_text.is_empty() {
                        combined_text.push('\n');
                    }
                    combined_text.push_str(&image_refs.join("\n"));
                }
                out.push(WireMessage::user(combined_text));
            }
            Role::Assistant => {
                let mut content = String::new();
                let mut reasoning = String::new();
                let mut calls: Vec<WireToolCall> = Vec::new();
                for block in &msg.parts {
                    match block {
                        ContentPart::Text { text, .. } => content.push_str(text),
                        ContentPart::Reasoning(reasoning_part) => {
                            reasoning.push_str(reasoning_part.display_text().unwrap_or(""));
                        }
                        ContentPart::ToolCall(call) => calls.push(call.clone()),
                        _ => {}
                    }
                }
                let mut parts: Vec<ContentPart> = Vec::new();
                let mut synthetic_thinking = false;
                if !content.is_empty() {
                    parts.push(ContentPart::text(content));
                } else if calls.is_empty() && !reasoning.is_empty() {
                    parts.push(ContentPart::text("[Thinking complete]"));
                    synthetic_thinking = true;
                }
                if provider.supports_reasoning_content && !reasoning.is_empty() {
                    parts.push(ContentPart::Reasoning(WireReasoning::text(reasoning)));
                }
                parts.extend(calls.into_iter().map(ContentPart::ToolCall));
                if !parts.is_empty() {
                    if synthetic_thinking {
                        synthetic_thinking_out_indices.push(out.len());
                    }
                    out.push(WireMessage::new(Role::Assistant, parts));
                }
            }
            Role::Tool => {

                let stale = stale_boundary.is_some_and(|boundary| msg_index < boundary);
                let mut dropped = 0usize;
                let mut parts: Vec<ContentPart> = Vec::new();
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
                            if stale && !result.images.is_empty() {
                                dropped += 1;
                                result.images.clear();
                            }
                            parts.push(ContentPart::ToolResult {
                                tool_use_id: tool_use_id.clone(),
                                name: Some(resolved),
                                result,
                            });
                        }

                        ContentPart::Image { mime_type, data } => {
                            if stale {
                                dropped += 1;
                                continue;
                            }
                            pending_media.push(media_message(mime_type, data));
                        }
                        ContentPart::ImageRef {
                            sha256, mime_type, ..
                        } => match qaqh_config_schema::image_store::load_image_b64(sha256, mime_type) {
                            _ if stale => {
                                dropped += 1;
                            }
                            Ok(data) => pending_media.push(media_message(mime_type, &data)),
                            Err(e) => log::warn!(
                                "[gate] image {sha256} load failed, dropped from chat request: {e}"
                            ),
                        },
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
                    out.push(WireMessage::new(Role::Tool, parts));
                }
            }
            _ => {}
        }
    }

    let mut produced = out.iter().enumerate().filter_map(|(out_idx, w)| {
        if w.role != Role::Assistant || synthetic_thinking_out_indices.contains(&out_idx) {
            return None;
        }
        let wire_text: String = w
            .parts
            .iter()
            .filter_map(|p| match p {
                ContentPart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        (!wire_text.is_empty()).then_some(wire_text)
    });
    for (input_idx, text) in &expected {
        match produced.next() {
            Some(wire_text) => {
                if wire_text != *text {
                    log::error!(
                        "[WIRE-LOSS] assistant 文本在投影后变化（输入消息 #{input_idx}，\
                         store {}B → wire {}B）——上下文数据丢失回归",
                        text.len(),
                        wire_text.len()
                    );
                }
            }
            None => {
                log::error!(
                    "[WIRE-LOSS] assistant 文本消息在投影后消失（输入消息 #{input_idx}，\
                     store {}B）——上下文数据丢失回归",
                    text.len()
                );
            }
        }
    }
    if !expected.is_empty() {
        let extra = produced.by_ref().count();
        if extra > 0 {
            log::error!("[WIRE-LOSS] 投影多出 {extra} 条带文本的 assistant 消息");
        }
    }
    drop(produced);

    out.append(&mut pending_media);
    out
}

fn media_message(mime_type: &str, data: &str) -> WireMessage {
    WireMessage::new(
        Role::User,
        vec![
            ContentPart::text(MEDIA_ATTACHMENT_TEXT),
            ContentPart::image(mime_type, data),
        ],
    )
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

fn chat_profile(provider: &ProviderConfig) -> Arc<ProviderProfile> {
    let mut p = ProviderProfile::new("qaqh-chat-compatible");
    p.reasoning.aliases.response_text = vec![
        "reasoning_content".to_string(),
        "reasoning".to_string(),
        "thinking".to_string(),
        "analysis_content".to_string(),
    ];
    p.reasoning.replay = if provider.supports_reasoning_content {
        ReasoningReplayPolicy::SameProvider
    } else {
        ReasoningReplayPolicy::Never
    };

    p.normalize.system_placement = crate::SystemPlacement::FirstToTopRestInPlace;
    p.reasoning.thinking = if !provider.supports_thinking {
        ThinkingRequestProfile::None
    } else {
        match provider.thinking_mode {
            ThinkingParamMode::OpenAi => ThinkingRequestProfile::ThinkingObject,
            ThinkingParamMode::QwenEnableThinking => {
                ThinkingRequestProfile::EnabledFlag("enable_thinking".to_string())
            }
            ThinkingParamMode::MiniMaxAdaptive => ThinkingRequestProfile::None,
        }
    };
    p.max_tokens_semantics = MaxTokensSemantics::MaxTokens;
    Arc::new(p)
}

fn build_adapter(
    provider: &ProviderConfig,
    model: &str,
    policy: &GateRetryPolicy,
) -> (EndpointAdapter, Arc<RetryHub>) {
    let full = build_chat_url(&provider.base_url, provider.chat_path.as_deref());
    let (base, path) = split_url(&full);

    let mut spec = EndpointSpec::new(
        ProtocolSurface::OpenAiChat,
        base,
        path,
        provider.auth_style(),
    );
    spec.profile = ProfileSelector::Custom(chat_profile(provider));
    let mut transport = crate::TransportConfig::default();
    transport.user_agent = HeaderValue::from_static(qaqh_config_schema::platform::QAQH_USER_AGENT);

    let hub = Arc::new(RetryHub::new(policy.max_retries));
    transport.audit_sink = Some(hub.clone());
    transport.audit_config = crate::AuditConfig {
        enabled: true,
        ..Default::default()
    };
    (
        EndpointAdapter::new(model, spec)
            .api_key(provider.api_key.clone())
            .retry_policy(sdk_retry_policy(policy))
            .transport(transport),
        hub,
    )
}

fn build_options(
    provider: &ProviderConfig,
    user_id: Option<&str>,
    policy: &GateRetryPolicy,
    streaming: bool,
) -> RequestOptions {
    let mut options = RequestOptions::new();
    options.timeout = Some(REQUEST_TOTAL_TIMEOUT);
    options.response_limits = roomy_response_limits();
    if streaming {
        options.idle_timeout = Some(policy.idle_timeout);
    }
    let switches = ProviderRequestOptions {

        tool_call_content: Some(crate::ToolCallContentMode::Omit),
        include_stream_usage: streaming.then_some(provider.include_stream_usage),
        do_sample: streaming.then_some(provider.do_sample).flatten(),
        ..Default::default()
    };
    options.provider_request = switches;
    apply_management_headers(provider, user_id, &mut options, false);
    for (name, value) in &provider.deepseek_account_headers {
        insert_header(&mut options, name, value);
    }
    options
}

fn build_chat_request(
    provider: &ProviderConfig,
    projected: Vec<WireMessage>,
    tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    streaming: bool,
) -> ChatRequest {
    let mut request = ChatRequest::new(projected);
    if provider.send_request_context
        && let Some(context) = &provider.request_context
    {
        request
            .extra_body
            .insert("metadata".into(), context.metadata());
    }
    request.tools = convert_tools(tools);
    request.max_output_tokens = Some(max_tokens);
    if provider.supports_thinking {
        request.reasoning = Some(ReasoningConfig::new().mode(ReasoningMode::Enabled));
        if matches!(provider.thinking_mode, ThinkingParamMode::MiniMaxAdaptive) {
            request
                .extra_body
                .insert("thinking".into(), serde_json::json!({"type": "adaptive"}));
            request
                .extra_body
                .insert("reasoning_split".into(), serde_json::json!(true));
        }
    }
    if streaming {
        if provider.supports_reasoning_effort
            && let Some(raw) = effort
        {
            let e = normalize_reasoning_effort(Some(raw.as_str())).unwrap_or(raw);
            let e = match &provider.effort_allowlist {
                Some(list) => clamp_effort_to_allowlist(&e, list),
                None => e,
            };
            request
                .extra_body
                .insert("reasoning_effort".into(), serde_json::json!(e));
        }
        if let Some(uid) = user_id.as_deref()
            && provider.user_id_mode.is_some()
            && !uid.is_empty()
        {
            request
                .extra_body
                .insert("user_id".into(), serde_json::json!(uid));
        }
    }
    apply_openrouter_provider_body(
        &mut request.extra_body,
        provider,
        user_id.as_deref(),
        !request.tools.is_empty(),
    );
    request
}

fn usage_to_info_chat(cache_field: &CacheTokenField, u: &WireUsage) -> ProviderUsage {
    let raw = u.raw.as_ref();
    let get = |key: &str| -> Option<u32> {
        raw.and_then(|r| r.get(key))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
    };
    let pt = get("prompt_tokens")
        .or(u.input_tokens.map(|v| v as u32))
        .unwrap_or(0);
    let ct = get("completion_tokens")
        .or(u.output_tokens.map(|v| v as u32))
        .unwrap_or(0);
    let extract_prompt_details_cached = || -> Option<u32> {
        raw.and_then(|r| r.get("prompt_tokens_details"))
            .and_then(|d| d.get("cached_tokens"))
            .and_then(|v| v.as_u64())
            .or(u.cache_read_tokens)
            .map(|v| v as u32)
    };
    let extract_usage_cached = || -> Option<u32> {
        raw.and_then(|r| r.get("cached_tokens"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32)
    };
    let (hit, miss, reported) = match cache_field {
        CacheTokenField::PromptCacheHitTokens => {
            let hit_value = raw.and_then(|r| r.get("prompt_cache_hit_tokens"));
            let miss_value = raw.and_then(|r| r.get("prompt_cache_miss_tokens"));
            if hit_value.is_some() || miss_value.is_some() {
                (
                    hit_value.and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    miss_value.and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    true,
                )
            } else if let Some(cached) =
                extract_prompt_details_cached().or_else(extract_usage_cached)
            {
                (cached, pt.saturating_sub(cached), true)
            } else {
                (0, 0, false)
            }
        }
        CacheTokenField::PromptDetailsCached => {
            if let Some(cached) = extract_prompt_details_cached() {
                (cached, pt.saturating_sub(cached), true)
            } else {
                (0, 0, false)
            }
        }
        CacheTokenField::UsageCachedTokens => {
            if let Some(cached) = extract_usage_cached() {
                (cached, pt.saturating_sub(cached), true)
            } else {
                (0, 0, false)
            }
        }
        CacheTokenField::None => (0, 0, false),
    };
    let rt = raw
        .and_then(|r| r.get("completion_tokens_details"))
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|v| v.as_u64())
        .or(u.reasoning_tokens)
        .unwrap_or(0) as u32;
    usage::normalize(
        usage::UsageSeed {
            prompt_tokens: pt,
            completion_tokens: ct,

            total_tokens: None,
            cache_hit_tokens: hit,
            cache_miss_tokens: miss,
            cache_reported: reported,
            reasoning_tokens: rt,
        },
        raw,
    )
}

#[allow(clippy::too_many_arguments)]
async fn run_sdk_stream(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
    api_key: &str,
    cache_field: &CacheTokenField,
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
        api_key,
        cache_field,
        hub,
        cancel,
        on_event,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn consume(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
    api_key: &str,
    cache_field: &CacheTokenField,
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
            let msg = log_and_emit_sdk_error("OpenAI", &e, api_key, on_event);
            return Outcome::Fatal(anyhow::anyhow!("{msg}"));
        }
    };
    hub.drain(&mut *on_event);

    let mut state = StreamState::new();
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
                    "native tool events are unsupported on Chat"
                ));
            }
            Ok(SdkEvent::Start { .. }) => {}
            Ok(SdkEvent::TextDelta { text }) => {

                state.text.push_str(&text);
                on_event(StreamEvent::ContentDelta(text));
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

                let entry = state.tools.entry(index).or_insert_with(|| {
                    (
                        id.filter(|s| !s.is_empty())
                            .unwrap_or_else(|| format!("toolu_{}", uuid_simple())),
                        name.unwrap_or_default(),
                        String::new(),
                    )
                });
                if !arguments_delta.is_empty() {
                    entry.2.push_str(&arguments_delta);
                    on_event(StreamEvent::ToolCallProgress {
                        index,
                        id: entry.0.clone(),
                        name: entry.1.clone(),
                        args_chunk: arguments_delta,
                    });
                }
            }
            Ok(SdkEvent::ToolCallProgress { .. }) => {}
            Ok(SdkEvent::ServerToolStatus { .. }) => {}
            Ok(SdkEvent::Usage { usage }) => {
                let u = usage_to_info_chat(cache_field, &usage);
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
                finish_reason,
                response,
                ..
            }) => {

                let Some(fr) = finish_reason else {
                    interrupted = Some("upstream closed stream before terminal event".to_string());
                    break;
                };
                state.stop = Some(fr);

                if state.usage.is_none()
                    && let Some(usage) = response.usage.as_ref()
                {
                    state.usage = Some(usage_to_info_chat(cache_field, usage));
                }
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
        state.finalize(false, on_event);
        return Outcome::Completed;
    }
    if state.had_output() {

        let why = interrupted.unwrap_or_else(|| "upstream closed stream mid-content".to_string());
        log::warn!("OpenAI SSE interrupted mid-stream: {why}");
        return Outcome::Fatal(anyhow::anyhow!("{why}"));
    }
    if let Some(why) = interrupted {
        log::warn!("OpenAI stream ended with no content (will retry): {why}");
    }
    Outcome::EmptyStream
}

#[allow(clippy::too_many_arguments)]
pub async fn chat_stream_chat(
    provider: &ProviderConfig,
    model: &str,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {

    let policy = GateRetryPolicy::from_spec(provider.retry.as_ref());
    let options = build_options(provider, user_id.as_deref(), &policy, true);
    let request = build_chat_request(
        provider,
        project_chat_messages(provider, messages, 0),
        tools,
        max_tokens,
        effort,
        user_id,
        true,
    );
    let (adapter, hub) = build_adapter(provider, model, &policy);

    let cache_field = provider.cache_field.clone();
    let api_key = provider.api_key.as_str();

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
            api_key,
            &cache_field,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> ProviderConfig {
        ProviderConfig::chat(
            "https://example.com/v1",
            "sk-test",
            "m",
            None,
            None,
            ThinkingParamMode::OpenAi,
            CacheTokenField::PromptCacheHitTokens,
            false,
            None,
        )
    }

    fn qa_msg(role: &str, content: Vec<ContentPart>) -> Message {
        Message::new(qaqh_tool_core::model::Role::from_name(role), content)
    }

    #[test]
    fn chat_url_builder_follows_legacy_shape() {
        assert_eq!(
            build_chat_url("https://api.openai.com/v1", None),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("https://x.com/v1/chat/completions", None),
            "https://x.com/v1/chat/completions"
        );
        assert_eq!(
            build_chat_url("https://x.com/v1", Some("/proxy/chat")),
            "https://x.com/v1/proxy/chat"
        );
        assert_eq!(
            build_chat_url("ignored", Some("http://127.0.0.1:8317/v1/chat/completions")),
            "http://127.0.0.1:8317/v1/chat/completions"
        );
        let (base, path) = split_url(&build_chat_url("https://api.deepseek.com/v1", None));
        assert_eq!(
            (base.as_str(), path.as_str()),
            ("https://api.deepseek.com", "/v1/chat/completions")
        );
    }

    #[test]
    fn media_flushed_after_whole_tool_batch() {
        let assistant = qa_msg(
            "assistant",
            vec![
                ContentPart::tool_use("call-1", "read_image", serde_json::json!({"i":1})),
                ContentPart::tool_use("call-2", "read_image", serde_json::json!({"i":2})),
            ],
        );
        let tool = |id: &str, img: bool| {
            let mut content = vec![ContentPart::ToolResult {
                tool_use_id: id.into(),
                name: None,
                result: qaqh_tool_core::ToolOutputPayload::ok("ran"),
            }];
            if img {
                content.push(ContentPart::image("image/png", "Zm9v"));
            }
            qa_msg("tool", content)
        };
        let msgs = vec![
            Message::user("go"),
            assistant,
            tool("call-1", true),
            tool("call-2", true),
        ];
        let out = project_chat_messages(&provider(), msgs, 0);
        let roles: Vec<&str> = out
            .iter()
            .map(|m| match &m.role {
                Role::User => "user",
                Role::Assistant => "assistant",
                Role::Tool => "tool",
                Role::System => "system",
                Role::Developer => "developer",
                Role::Custom(_) => "other",
            })
            .collect();

        assert_eq!(
            roles,
            vec!["user", "assistant", "tool", "tool", "user", "user"],
            "{roles:?}"
        );
        let ContentPart::ToolResult { result: _, .. } = &out[2].parts[0] else {
            panic!()
        };
        let has_image = matches!(&out[4].parts[1], ContentPart::Image { .. });
        assert!(has_image, "media 消息须带 Image part");
    }

    #[test]
    fn stale_tool_images_are_stubbed_across_user_boundary() {
        let _guard = crate::sdk_common::test_support::DataDirGuard::acquire();
        let b64 = "Zm9vYmFy";
        let sha =
            qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
        let tool = |id: &str| {
            qa_msg(
                "tool",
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
                ],
            )
        };
        let tool_use = |id: &str| {
            qa_msg(
                "assistant",
                vec![ContentPart::tool_use(id.to_string(), "read_image", serde_json::json!({"path": "a.png"}))],
            )
        };
        let msgs = vec![
            Message::user("round 1"),
            tool_use("call-1"),
            tool("call-1"),
            Message::user("round 2"),
            tool_use("call-2"),
            tool("call-2"),
        ];
        let out = project_chat_messages(&provider(), msgs, 0);
        let tools: Vec<_> = out.iter().filter(|m| m.role == Role::Tool).collect();
        assert_eq!(tools.len(), 2);
        let ContentPart::ToolResult { result: stale, .. } = &tools[0].parts[0] else {
            panic!("expected tool result part");
        };
        assert!(
            stale.text.contains("image removed from replay"),
            "stale 工具结果必须带说明行"
        );
        let ContentPart::ToolResult { result: fresh, .. } = &tools[1].parts[0] else {
            panic!("expected tool result part");
        };
        assert!(
            !fresh.text.contains("image removed from replay"),
            "当轮工具结果不得带说明行"
        );

        let media: Vec<_> = out
            .iter()
            .filter(|m| {
                m.role == Role::User && m.parts.iter().any(|p| matches!(p, ContentPart::Image { .. }))
            })
            .collect();
        assert_eq!(media.len(), 1, "只有当轮的图产生合成 media 消息");
    }

    #[test]
    fn reasoning_only_assistant_gets_thinking_complete_fallback() {
        let msgs = vec![
            Message::user("q"),
            qa_msg(
                "assistant",
                vec![ContentPart::reasoning_with_kind("hm".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text))],
            ),
        ];
        let out = project_chat_messages(&provider(), msgs, 0);
        let assistant = &out[1];
        assert!(
            matches!(&assistant.parts[0], ContentPart::Text { text, .. } if text == "[Thinking complete]")
        );

        assert!(matches!(&assistant.parts[1], ContentPart::Reasoning(_)));

        let mut no_replay = provider();
        no_replay.supports_reasoning_content = false;
        let out = project_chat_messages(
            &no_replay,
            vec![
                Message::user("q"),
                qa_msg(
                    "assistant",
                    vec![ContentPart::reasoning_with_kind("hm".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text))],
                ),
            ],
            0,
        );
        assert_eq!(out[1].parts.len(), 1, "关闭回放时不得带 reasoning part");
    }

    #[test]
    fn empty_assistant_is_skipped() {
        let out = project_chat_messages(
            &provider(),
            vec![Message::user("q"), qa_msg("assistant", vec![])],
            0,
        );
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn profile_maps_thinking_modes_and_replay() {
        let mut p = provider();
        p.supports_thinking = true;
        let prof = chat_profile(&p);
        assert_eq!(
            prof.reasoning.thinking,
            ThinkingRequestProfile::ThinkingObject
        );
        assert_eq!(prof.reasoning.replay, ReasoningReplayPolicy::SameProvider);

        p.thinking_mode = ThinkingParamMode::QwenEnableThinking;
        assert_eq!(
            chat_profile(&p).reasoning.thinking,
            ThinkingRequestProfile::EnabledFlag("enable_thinking".to_string())
        );
        p.thinking_mode = ThinkingParamMode::MiniMaxAdaptive;
        assert_eq!(
            chat_profile(&p).reasoning.thinking,
            ThinkingRequestProfile::None
        );

        p.supports_thinking = false;
        p.supports_reasoning_content = false;
        let prof = chat_profile(&p);
        assert_eq!(prof.reasoning.thinking, ThinkingRequestProfile::None);
        assert_eq!(prof.reasoning.replay, ReasoningReplayPolicy::Never);
    }

    #[test]
    fn minimax_static_thinking_lands_in_extra_body() {
        let mut p = provider();
        p.supports_thinking = true;
        p.thinking_mode = ThinkingParamMode::MiniMaxAdaptive;
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            None,
            None,
            true,
        );
        assert_eq!(
            req.extra_body["thinking"],
            serde_json::json!({"type": "adaptive"})
        );
        assert_eq!(req.extra_body["reasoning_split"], serde_json::json!(true));
    }

    #[test]
    fn effort_is_normalized_clamped_and_sent_via_extra_body() {
        let mut p = provider();
        p.supports_reasoning_effort = true;
        p.effort_allowlist = Some(vec!["low".into(), "high".into(), "max".into()]);
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            Some("medium".into()),
            None,
            true,
        );
        assert_eq!(
            req.extra_body["reasoning_effort"],
            serde_json::json!("high")
        );

        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            Some("none".into()),
            None,
            true,
        );
        assert_eq!(req.extra_body["reasoning_effort"], serde_json::json!("low"));
    }

    #[test]
    fn openrouter_require_parameters_object_is_preserved() {
        let mut p = provider();
        p.require_provider_parameters = true;
        let tools = vec![ToolDef {
            call_type: "function".into(),
            function: qaqh_tool_core::ToolFunction {
                name: "exec".into(),
                description: "d".into(),
                parameters: serde_json::json!({"type":"object"}),
            },
        }];
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            Some(tools),
            100,
            None,
            None,
            true,
        );
        assert_eq!(
            req.extra_body["provider"],
            serde_json::json!({"require_parameters": true})
        );

        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            None,
            None,
            true,
        );
        assert!(!req.extra_body.contains_key("provider"));
    }

    #[test]
    fn cache_field_selection_follows_endpoint_declaration() {
        let raw = serde_json::json!({
            "prompt_tokens": 1000,
            "completion_tokens": 50,
            "prompt_cache_hit_tokens": 800,
            "prompt_cache_miss_tokens": 200,
            "prompt_tokens_details": {"cached_tokens": 700},
            "completion_tokens_details": {"reasoning_tokens": 20}
        });
        let u = WireUsage {
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            raw: Some(raw.clone()),
        };
        let hit_miss = usage_to_info_chat(&CacheTokenField::PromptCacheHitTokens, &u);
        assert_eq!(
            (
                hit_miss.prompt_cache_hit_tokens,
                hit_miss.prompt_cache_miss_tokens
            ),
            (800, 200)
        );
        assert_eq!(hit_miss.reasoning_tokens, 20);

        let details = usage_to_info_chat(&CacheTokenField::PromptDetailsCached, &u);
        assert_eq!(
            (
                details.prompt_cache_hit_tokens,
                details.prompt_cache_miss_tokens
            ),
            (700, 300)
        );

        let none = usage_to_info_chat(&CacheTokenField::None, &u);
        assert_eq!(
            (none.prompt_cache_hit_tokens, none.prompt_cache_miss_tokens),
            (0, 0)
        );
        assert_eq!(none.cache_usage_reported, Some(false));
        assert_eq!(none.total_tokens, 1050);
    }

    #[test]
    fn generic_chat_cache_field_falls_back_to_prompt_tokens_details_and_cached_tokens() {
        let bigmodel_raw = serde_json::json!({
            "prompt_tokens": 1075,
            "completion_tokens": 241,
            "prompt_tokens_details": {"cached_tokens": 1024},
            "completion_tokens_details": {"reasoning_tokens": 18},
            "total_tokens": 1316
        });
        let bigmodel_u = WireUsage {
            input_tokens: Some(1075),
            output_tokens: Some(241),
            total_tokens: Some(1316),
            cache_read_tokens: Some(1024),
            cache_write_tokens: None,
            reasoning_tokens: Some(18),
            raw: Some(bigmodel_raw),
        };
        let parsed = usage_to_info_chat(&CacheTokenField::PromptCacheHitTokens, &bigmodel_u);
        assert_eq!(parsed.prompt_cache_hit_tokens, 1024);
        assert_eq!(parsed.prompt_cache_miss_tokens, 51);
        assert_eq!(parsed.cache_usage_reported, Some(true));
        assert_eq!(parsed.reasoning_tokens, 18);

        let zero_cached_u = WireUsage {
            input_tokens: Some(4200),
            output_tokens: Some(120),
            total_tokens: Some(4320),
            cache_read_tokens: Some(0),
            cache_write_tokens: None,
            reasoning_tokens: Some(0),
            raw: Some(serde_json::json!({
                "prompt_tokens": 4200,
                "completion_tokens": 120,
                "prompt_tokens_details": {"cached_tokens": 0}
            })),
        };
        let zero_parsed =
            usage_to_info_chat(&CacheTokenField::PromptCacheHitTokens, &zero_cached_u);
        assert_eq!(zero_parsed.prompt_cache_hit_tokens, 0);
        assert_eq!(zero_parsed.prompt_cache_miss_tokens, 4200);
        assert_eq!(zero_parsed.cache_usage_reported, Some(true));

        let top_level_cached_u = WireUsage {
            input_tokens: Some(500),
            output_tokens: Some(40),
            total_tokens: Some(540),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            raw: Some(serde_json::json!({
                "prompt_tokens": 500,
                "completion_tokens": 40,
                "cached_tokens": 320
            })),
        };
        let top_parsed =
            usage_to_info_chat(&CacheTokenField::PromptCacheHitTokens, &top_level_cached_u);
        assert_eq!(top_parsed.prompt_cache_hit_tokens, 320);
        assert_eq!(top_parsed.prompt_cache_miss_tokens, 180);
        assert_eq!(top_parsed.cache_usage_reported, Some(true));
    }

    #[test]
    fn user_id_only_sent_when_mode_declared() {
        let mut p = provider();
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            None,
            Some("u1".into()),
            true,
        );
        assert!(!req.extra_body.contains_key("user_id"));
        p.user_id_mode = Some(qaqh_config_schema::provider::UserSendMode::Body);
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            None,
            100,
            None,
            Some("u1".into()),
            true,
        );
        assert_eq!(req.extra_body["user_id"], serde_json::json!("u1"));
    }

    #[test]
    fn openrouter_chat_merges_routing_with_require_parameters_and_headers() {
        let mut p = ProviderConfig::chat(
            "https://openrouter.ai/api/v1",
            "sk-or-test",
            "tencent/hy4-flash",
            None,
            None,
            ThinkingParamMode::OpenAi,
            CacheTokenField::PromptCacheHitTokens,
            false,
            None,
        )
        .with_openrouter_compat()
        .with_openrouter_routing(Some(qaqh_config_schema::provider::OpenRouterProviderRouting {
            only: vec!["tencent/fp8".into()],
            allow_fallbacks: Some(false),
            ..Default::default()
        }));
        let tools = vec![ToolDef {
            call_type: "function".into(),
            function: qaqh_tool_core::ToolFunction {
                name: "exec".into(),
                description: "d".into(),
                parameters: serde_json::json!({"type":"object"}),
            },
        }];
        let req = build_chat_request(
            &p,
            vec![WireMessage::user("hi")],
            Some(tools),
            100,
            None,
            Some("ses_01A".into()),
            true,
        );
        assert_eq!(
            req.extra_body["provider"],
            serde_json::json!({
                "only": ["tencent/fp8"],
                "allow_fallbacks": false,
                "require_parameters": true,
            })
        );
        assert_eq!(req.extra_body["session_id"], serde_json::json!("ses_01A"));

        let opts = build_options(&p, Some("ses_01A"), &GateRetryPolicy::default(), true);
        assert_eq!(
            opts.headers
                .get("x-openrouter-categories")
                .and_then(|v| v.to_str().ok()),
            Some(crate::gateway::OPENROUTER_CATEGORIES)
        );
        assert_eq!(
            opts.headers.get("x-session-id").and_then(|v| v.to_str().ok()),
            Some("ses_01A")
        );

        p.openrouter_routing = None;
        let opts_plain = build_options(&p, None, &GateRetryPolicy::default(), true);
        assert!(opts_plain.headers.get("x-session-id").is_none());
    }

    #[test]
    fn gateway_chat_sends_session_id_header_and_respects_custom_override() {
        let p = ProviderConfig::chat(
            "http://127.0.0.1:3425/v1",
            "magpie-qaqh",
            "work/hy4.1-flash",
            None,
            None,
            ThinkingParamMode::OpenAi,
            CacheTokenField::PromptCacheHitTokens,
            false,
            None,
        );
        let opts = build_options(&p, Some("ses_01CHAT"), &GateRetryPolicy::default(), true);
        assert_eq!(
            opts.headers.get("x-session-id").and_then(|v| v.to_str().ok()),
            Some("ses_01CHAT")
        );
        assert!(opts.headers.get("http-referer").is_none());

        let opts_bad = build_options(&p, Some("bad session id!"), &GateRetryPolicy::default(), true);
        assert!(opts_bad.headers.get("x-session-id").is_none());

        let custom = p.with_custom_headers(vec![("X-Session-Id".into(), "pinned-chat".into())]);
        let opts_custom =
            build_options(&custom, Some("ses_01CHAT"), &GateRetryPolicy::default(), true);
        assert_eq!(
            opts_custom
                .headers
                .get("x-session-id")
                .and_then(|v| v.to_str().ok()),
            Some("pinned-chat")
        );
    }
}
