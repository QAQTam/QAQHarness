
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::StreamExt;
use crate::{
    AuthStyle, ChatRequest, EndpointAdapter, EndpointSpec, Error as SdkError,
    Message as WireMessage, ModelAdapter, ContentPart, ProtocolSurface, Reasoning as WireReasoning,
    ReasoningConfig, ReasoningEffort, RequestOptions, Role, ToolSpec, ToolCall as WireToolCall,
    Usage as WireUsage,
};
use reqwest::header::HeaderValue;

use qaqh_tool_core::model::Message;
use crate::stream::StreamEvent as SdkEvent;

use crate::usage;
use qaqh_tool_core::ToolDef;
use qaqh_config_schema::provider::ProviderUsage;

use super::sdk_common::{
    CancelWatch, Outcome, REQUEST_TOTAL_TIMEOUT, RetryHub, StreamState, apply_management_headers,
    empty_stream_backoff, log_and_emit_sdk_error, roomy_response_limits, sdk_retry_policy,
    tool_names_by_id, tool_result_name, uuid_simple,
};
use super::transport::{RetryPolicy as GateRetryPolicy, SseTrace, is_cancelled};
use crate::gateway::{
    ProviderConfig, StreamEvent, clamp_effort_to_allowlist, normalize_reasoning_effort,
};

const MEDIA_ATTACHMENT_TEXT: &str = "Attached media from tool result:";

fn stream_path_for(path: &str) -> String {
    path.replace(":generateContent", ":streamGenerateContent")
}

pub(crate) fn project_messages(
    messages: Vec<Message>,
    image_index_base: usize,
) -> Vec<WireMessage> {
    let names = tool_names_by_id(&messages);
    let mut out: Vec<WireMessage> = Vec::new();
    let mut pending_media: Vec<WireMessage> = Vec::new();
    let mut img_idx = image_index_base;

    let stale_boundary = super::sdk_common::stale_image_boundary(&messages);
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
                if !content.is_empty() {
                    parts.push(ContentPart::text(content));
                } else if calls.is_empty() && !reasoning.is_empty() {
                    parts.push(ContentPart::text("[Thinking complete]"));
                }
                if !reasoning.is_empty() {

                    parts.push(ContentPart::Reasoning(WireReasoning::text(reasoning)));
                }
                parts.extend(calls.into_iter().map(ContentPart::ToolCall));
                if !parts.is_empty() {
                    out.push(WireMessage::new(Role::Assistant, parts));
                }
            }
            Role::Tool => {

                let stale = stale_boundary.is_some_and(|boundary| msg_index < boundary);
                let mut dropped = 0usize;
                let mut parts: Vec<ContentPart> = Vec::new();
                for block in &msg.parts {
                    if let ContentPart::ToolResult {
                        tool_use_id,
                        name,
                        result,
                    } = block
                    {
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
                    match block {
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
                                "[gate] image {sha256} load failed, dropped from gemini request: {e}"
                            ),
                        },
                        _ => {}
                    }
                }
                if !parts.is_empty() {
                    if dropped > 0
                        && let Some(ContentPart::ToolResult { result, .. }) = parts.last_mut()
                    {
                        result.text.push('\n');
                        result.text.push_str(super::sdk_common::STALE_IMAGE_STUB);
                    }
                    out.push(WireMessage::new(Role::Tool, parts));
                }
            }
            _ => {}
        }
    }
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

fn gemini_effort(effort: &str) -> Option<ReasoningEffort> {
    Some(match effort {
        "low" => ReasoningEffort::Low,
        "medium" => ReasoningEffort::Medium,
        "high" => ReasoningEffort::High,
        "xhigh" => ReasoningEffort::XHigh,
        "max" => ReasoningEffort::Max,
        "ultra" => ReasoningEffort::Ultra,
        _ => return None,
    })
}

fn build_adapter(
    provider: &ProviderConfig,
    model: &str,
    policy: &GateRetryPolicy,
) -> (EndpointAdapter, Arc<RetryHub>) {
    let path = provider
        .gemini_path
        .clone()
        .unwrap_or_else(|| "/models/{model}:generateContent".to_string());
    let mut spec = EndpointSpec::new(
        ProtocolSurface::GeminiGenerateContent,
        provider.base_url.clone(),
        path.clone(),
        AuthStyle::QueryKey {
            parameter: "key".to_string(),
        },
    );
    spec.stream_path = Some(stream_path_for(&path));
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
    apply_management_headers(provider, user_id, &mut options, false);
    options
}

fn build_request(
    provider: &ProviderConfig,
    projected: Vec<WireMessage>,
    tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    streaming: bool,
) -> ChatRequest {
    let mut request = ChatRequest::new(projected);
    request.tools = convert_tools(tools);
    request.max_output_tokens = Some(max_tokens);
    if provider.supports_thinking && streaming {
        let mut reasoning = ReasoningConfig::new().include_text(true);
        if provider.supports_reasoning_effort
            && let Some(level) = effort
                .as_deref()
                .and_then(|raw| normalize_reasoning_effort(Some(raw)))
                .map(|e| match &provider.effort_allowlist {
                    Some(list) => clamp_effort_to_allowlist(&e, list),
                    None => e,
                })
                .and_then(|e| gemini_effort(&e))
        {
            reasoning = reasoning.effort(level);
        }
        request.reasoning = Some(reasoning);
    }
    request
}

fn usage_to_info(u: &WireUsage) -> ProviderUsage {
    let prompt = u.input_tokens.unwrap_or(0) as u32;
    let completion = u.output_tokens.unwrap_or(0) as u32;
    let hit = u.cache_read_tokens.unwrap_or(0) as u32;
    usage::normalize(
        usage::UsageSeed {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: u.total_tokens.map(|v| v as u32),
            cache_hit_tokens: hit,
            cache_miss_tokens: prompt.saturating_sub(hit),
            cache_reported: u.cache_read_tokens.is_some(),
            reasoning_tokens: u.reasoning_tokens.unwrap_or(0) as u32,
        },
        u.raw.as_ref(),
    )
}

async fn run_sdk_stream(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
    api_key: &str,
    hub: &RetryHub,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> Outcome {
    let watch = CancelWatch::start(cancel);
    let mut options = options.clone();
    options.cancellation = Some(watch.token().clone());
    consume(adapter, request, &options, api_key, hub, cancel, on_event).await
}

#[allow(clippy::too_many_arguments)]
async fn consume(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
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
            let msg = log_and_emit_sdk_error("Gemini", &e, api_key, on_event);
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
                    "native tool events are unsupported on Gemini"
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
                let u = usage_to_info(&usage);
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
                    state.usage = Some(usage_to_info(usage));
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
        log::warn!("Gemini SSE interrupted mid-stream: {why}");
        return Outcome::Fatal(anyhow::anyhow!("{why}"));
    }
    if let Some(why) = interrupted {
        log::warn!("Gemini stream ended with no content (will retry): {why}");
    }
    Outcome::EmptyStream
}

#[allow(clippy::too_many_arguments)]
pub async fn chat_stream_gemini(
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
    let request = build_request(
        provider,
        project_messages(messages, 0),
        tools,
        max_tokens,
        effort,
        true,
    );
    let policy = GateRetryPolicy::from_spec(provider.retry.as_ref());
    let (adapter, hub) = build_adapter(provider, model, &policy);
    let options = build_options(provider, user_id.as_deref(), &policy, true);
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
        match run_sdk_stream(&adapter, &request, &options, api_key, &hub, cancel, &mut traced)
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
    use qaqh_tool_core::ToolOutputPayload;

    fn gemini_provider() -> ProviderConfig {
        ProviderConfig::gemini(
            "https://example.com/v1beta",
            "sk-test",
            "gemini-3-flash",
            None,
        )
    }

    #[test]
    fn stream_path_switches_the_sync_suffix_and_keeps_custom_prefixes() {
        assert_eq!(
            stream_path_for("/models/{model}:generateContent"),
            "/models/{model}:streamGenerateContent"
        );
        assert_eq!(
            stream_path_for("/v1beta/models/{model}:generateContent"),
            "/v1beta/models/{model}:streamGenerateContent"
        );

        assert_eq!(stream_path_for("/custom/gemini"), "/custom/gemini");
    }

    #[test]
    fn effort_ladder_maps_onto_the_sdk_levels() {
        assert_eq!(gemini_effort("low"), Some(ReasoningEffort::Low));
        assert_eq!(gemini_effort("medium"), Some(ReasoningEffort::Medium));
        assert_eq!(gemini_effort("high"), Some(ReasoningEffort::High));
        assert_eq!(gemini_effort("xhigh"), Some(ReasoningEffort::XHigh));
        assert_eq!(gemini_effort("max"), Some(ReasoningEffort::Max));
        assert_eq!(gemini_effort("ultra"), Some(ReasoningEffort::Ultra));
    }

    #[test]
    fn thinking_is_requested_only_on_the_streaming_path() {
        let provider = gemini_provider();
        let streamed = build_request(
            &provider,
            Vec::new(),
            None,
            1024,
            Some("high".to_string()),
            true,
        );
        let reasoning = streamed.reasoning.expect("streaming requests reasoning");
        assert_eq!(reasoning.effort, Some(ReasoningEffort::High));
        assert_eq!(reasoning.include_text, Some(true));

        let sync = build_request(
            &provider,
            Vec::new(),
            None,
            1024,
            Some("high".to_string()),
            false,
        );
        assert!(
            sync.reasoning.is_none(),
            "sync path must not force thinking"
        );
    }

    #[test]
    fn tool_result_name_is_resolved_from_the_assistant_turn() {
        let history = vec![
            Message {
                msg_id: None,
                role: Role::Assistant,
                name: None,
    parts: vec![ContentPart::tool_use("toolu_abc", "exec", serde_json::json!({"cmd": "ls"}))],
},
            Message::tool_result("toolu_abc", ToolOutputPayload::ok("done")),
        ];
        let projected = project_messages(history, 0);
        let tool = projected
            .iter()
            .find(|m| m.role == Role::Tool)
            .expect("tool message projected");
        let ContentPart::ToolResult {
            tool_use_id,
            name,
            ..
        } = &tool.parts[0]
        else {
            panic!("expected tool result part");
        };
        assert_eq!(
            name.as_deref(),
            Some("exec"),
            "functionResponse.name must match the call"
        );
        assert_eq!(tool_use_id, "toolu_abc");
    }

    #[test]
    fn stale_tool_images_are_stubbed_across_user_boundary() {
        let _guard = crate::sdk_common::test_support::DataDirGuard::acquire();
        let b64 = "Zm9vYmFy";
        let sha =
            qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
        let tool_use = |id: &str| Message {
    msg_id: None,
    role: Role::Assistant,
    name: None,
    parts: vec![ContentPart::tool_use(id.to_string(), "read_image", serde_json::json!({"path": "a.png"}))],
};
        let tool = |id: &str| Message {
    msg_id: None,
    role: Role::Tool,
    name: None,
    parts: vec![
                ContentPart::ToolResult {
                    tool_use_id: id.into(),
                    name: None,
                    result: ToolOutputPayload::ok("image attached"),
                },
                ContentPart::ImageRef {
                    sha256: sha.clone(),
                    mime_type: "image/png".into(),
                    bytes_len: b64.len(),
                },
            ],
};
        let history = vec![
            Message::user("round 1"),
            tool_use("toolu_1"),
            tool("toolu_1"),
            Message::user("round 2"),
            tool_use("toolu_2"),
            tool("toolu_2"),
        ];
        let projected = project_messages(history, 0);
        let tools: Vec<_> = projected.iter().filter(|m| m.role == Role::Tool).collect();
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
        let media = projected
            .iter()
            .filter(|m| {
                m.role == Role::User && m.parts.iter().any(|p| matches!(p, ContentPart::Image { .. }))
            })
            .count();
        assert_eq!(media, 1, "只有当轮的图产生 pending media 消息");
    }

    #[test]
    fn assistant_reasoning_replays_as_a_thought_part_without_state() {
        let history = vec![Message {
    msg_id: None,
    role: Role::Assistant,
    name: None,
    parts: vec![ContentPart::reasoning_with_kind("先规划。".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text))],
}];
        let projected = project_messages(history, 0);
        let ContentPart::Reasoning(reasoning) = projected[0]
            .parts
            .iter()
            .find(|p| matches!(p, ContentPart::Reasoning(_)))
            .expect("reasoning part projected")
        else {
            unreachable!("find() matched a reasoning part");
        };
        assert_eq!(reasoning.text.as_deref(), Some("先规划。"));
        assert!(
            reasoning.state.is_none(),
            "signature is not persisted in history"
        );
    }

    #[test]
    fn gemini_build_options_sets_session_id_header_and_respects_custom_override() {
        let p = ProviderConfig::gemini("http://127.0.0.1:3425/v1beta", "magpie-qaqh", "gemini-2.5-pro", None);
        let opts = build_options(&p, Some("ses_01GEM"), &GateRetryPolicy::default(), true);
        assert_eq!(
            opts.headers.get("x-session-id").and_then(|v| v.to_str().ok()),
            Some("ses_01GEM")
        );

        let opts_bad = build_options(&p, Some("bad session id!"), &GateRetryPolicy::default(), true);
        assert!(opts_bad.headers.get("x-session-id").is_none());

        let custom = p.with_custom_headers(vec![("X-Session-Id".into(), "pinned-id".into())]);
        let opts_custom = build_options(&custom, Some("ses_01GEM"), &GateRetryPolicy::default(), true);
        assert_eq!(
            opts_custom.headers.get("x-session-id").and_then(|v| v.to_str().ok()),
            Some("pinned-id")
        );
    }
            }
