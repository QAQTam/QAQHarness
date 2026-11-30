
mod projection;
mod reconcile;

pub(crate) use projection::project_responses_messages;
#[cfg(test)]
use projection::provider_state_item;
#[cfg(all(test, feature = "native-tool-plan"))]
use projection::native_call_from_item;
#[cfg(test)]
use reconcile::freeform_custom_blocks;
use reconcile::{assemble_terminal_blocks, interpret_provider_stream, reconcile_streamed_tool_calls};

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::StreamExt;
use mutil_ai::{
    ChatRequest, CustomToolFormat, EndpointAdapter, EndpointSpec, Error as SdkError,
    Message as WireMessage, ModelAdapter, Part, ProfileSelector, ProtocolSurface, ProviderProfile,
    ProviderRequestOptions, ReasoningConfig, ReasoningEffort, ReasoningSummary, RequestOptions,
    Role, ScopedToolDeclaration, ServerTool, ServerToolState, StreamEvent as SdkEvent,
    ToolDeclaration, ToolSpec, TransportConfig, Usage as WireUsage,
};
#[cfg(test)]
use mutil_ai::ToolCall as WireToolCall;
#[cfg(feature = "native-tool-plan")]
use qaqh_tool_core::model_tool_plan::{
    CustomFormat, ModelToolDeclaration, ModelToolKind, ModelToolPlan, NativeToolCall as PlanCall,
    NativeToolCompletion as PlanCompletion, NativeToolPayload as PlanPayload,
};

use reqwest::header::HeaderValue;

use crate::usage;
use qaqh_types::{ContentBlock, Message, ToolDef, UsageInfo};

#[cfg(not(feature = "native-tool-plan"))]
#[derive(Debug)]
pub(super) enum ModelToolPlan {}

use super::sdk_common::{
    CancelWatch, Outcome, REQUEST_TOTAL_TIMEOUT, RetryHub, adopt_identity,
    apply_management_headers, apply_openrouter_provider_body, empty_stream_backoff, insert_header,
    log_and_emit_sdk_error, roomy_response_limits, sdk_retry_policy, split_url,
};
use super::transport::{
    RetryPolicy as GateRetryPolicy, SseTrace, empty_request_noop_done_event, is_cancelled,
};
use super::types::{
    EFFORT_LADDER, ProviderConfig, ResponsesCompat, StreamEvent, normalize_reasoning_effort,
    stored_reasoning_kind,
};

fn build_responses_url(base_url: &str, responses_path: Option<&str>) -> String {
    if let Some(path) = responses_path {
        if path.starts_with("http") {
            return path.to_string();
        }
        let base = base_url.trim_end_matches('/');
        return format!("{}{}", base, path);
    }
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/responses") {
        base.to_string()
    } else {
        format!("{}/responses", base)
    }
}

fn provider_function_name<'a>(name: &'a str, compat: &'a ResponsesCompat) -> &'a str {
    if name != "search" {
        return name;
    }
    compat
        .search_function_alias
        .as_deref()
        .filter(|alias| !alias.is_empty())
        .unwrap_or(name)
}

pub(super) fn canonical_function_name(name: &str, compat: &ResponsesCompat) -> String {
    match compat.search_function_alias.as_deref() {
        Some(alias) if !alias.is_empty() && name == alias => "search".into(),
        _ => name.to_string(),
    }
}

fn clamp_effort(effort: Option<String>, max: &str) -> ReasoningEffort {
    let requested = effort
        .as_deref()
        .and_then(|e| normalize_reasoning_effort(Some(e)))
        .unwrap_or_else(|| "medium".into());
    let max_idx = EFFORT_LADDER.iter().position(|&v| v == max).unwrap_or(4);
    let idx = EFFORT_LADDER
        .iter()
        .position(|&v| v == requested)
        .unwrap_or(max_idx)
        .min(max_idx);
    match EFFORT_LADDER[idx] {
        "low" => ReasoningEffort::Low,
        "high" => ReasoningEffort::High,
        "xhigh" => ReasoningEffort::XHigh,
        "max" => ReasoningEffort::Max,
        "ultra" => ReasoningEffort::Ultra,
        _ => ReasoningEffort::Medium,
    }
}

fn sanitize_openai_schema(value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    const TYPES: &[&str] = &[
        "string", "number", "boolean", "integer", "object", "array", "null",
    ];
    const COMPOSITION_KEYS: &[&str] = &["anyOf", "oneOf", "allOf"];
    match value {
        Value::Bool(_) => serde_json::json!({"type": "string"}),
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_openai_schema).collect()),
        Value::Object(map) => {
            let mut result = serde_json::Map::new();
            if let Some(Value::String(s)) = map.get("$ref") {
                result.insert("$ref".into(), Value::String(s.clone()));
            }
            if let Some(Value::String(s)) = map.get("description") {
                result.insert("description".into(), Value::String(s.clone()));
            }
            if map.contains_key("const") {
                if let Some(v) = map.get("const") {
                    result.insert("enum".into(), Value::Array(vec![sanitize_openai_schema(v)]));
                }
            } else if let Some(Value::Array(arr)) = map.get("enum") {
                result.insert("enum".into(), Value::Array(arr.clone()));
            }
            if let Some(Value::Object(props)) = map.get("properties") {
                let mut new_props = serde_json::Map::new();
                for (k, v) in props {
                    new_props.insert(k.clone(), sanitize_openai_schema(v));
                }
                result.insert("properties".into(), Value::Object(new_props));
            }
            if let Some(Value::Array(req)) = map.get("required") {
                let filtered: Vec<Value> = req.iter().filter(|v| v.is_string()).cloned().collect();
                result.insert("required".into(), Value::Array(filtered));
            }
            if map.contains_key("items")
                && let Some(v) = map.get("items")
            {
                result.insert("items".into(), sanitize_openai_schema(v));
            }
            if map.contains_key("additionalProperties")
                && let Some(v) = map.get("additionalProperties")
            {
                let sanitized = if v.is_boolean() {
                    v.clone()
                } else {
                    sanitize_openai_schema(v)
                };
                result.insert("additionalProperties".into(), sanitized);
            }
            for key in COMPOSITION_KEYS {
                if let Some(Value::Array(arr)) = map.get(*key) {
                    let sanitized: Vec<Value> = arr.iter().map(sanitize_openai_schema).collect();
                    result.insert((*key).into(), Value::Array(sanitized));
                }
            }
            for key in ["$defs", "definitions"] {
                if let Some(Value::Object(obj)) = map.get(key) {
                    let mut new_defs = serde_json::Map::new();
                    for (k, v) in obj {
                        new_defs.insert(k.clone(), sanitize_openai_schema(v));
                    }
                    result.insert(key.into(), Value::Object(new_defs));
                }
            }
            let mut schema_types: Vec<String> = Vec::new();
            if let Some(t) = map.get("type") {
                match t {
                    Value::String(s) => {
                        if TYPES.contains(&s.as_str()) {
                            schema_types.push(s.clone());
                        }
                    }
                    Value::Array(arr) => {
                        for v in arr {
                            if let Value::String(s) = v
                                && TYPES.contains(&s.as_str())
                            {
                                schema_types.push(s.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
            if schema_types.is_empty()
                && (result.contains_key("$ref")
                    || COMPOSITION_KEYS.iter().any(|k| result.contains_key(*k)))
            {
                return Value::Object(result);
            }
            let inferred: Vec<String> = if !schema_types.is_empty() {
                schema_types.clone()
            } else if ["properties", "required", "additionalProperties"]
                .iter()
                .any(|k| map.contains_key(*k))
            {
                vec!["object".into()]
            } else if ["items", "prefixItems"]
                .iter()
                .any(|k| map.contains_key(*k))
            {
                vec!["array".into()]
            } else if result.contains_key("enum") || map.contains_key("format") {
                vec!["string".into()]
            } else if [
                "minimum",
                "maximum",
                "exclusiveMinimum",
                "exclusiveMaximum",
                "multipleOf",
            ]
            .iter()
            .any(|k| map.contains_key(*k))
            {
                vec!["number".into()]
            } else {
                vec![]
            };
            if inferred.is_empty() {
                return Value::Object(serde_json::Map::new());
            }
            if inferred.len() == 1 {
                result.insert("type".into(), Value::String(inferred[0].clone()));
            } else {
                result.insert(
                    "type".into(),
                    Value::Array(inferred.iter().map(|s| Value::String(s.clone())).collect()),
                );
            }
            if inferred.contains(&"object".to_string()) && !result.contains_key("properties") {
                result.insert("properties".into(), Value::Object(serde_json::Map::new()));
            }
            if inferred.contains(&"array".to_string()) && !result.contains_key("items") {
                result.insert("items".into(), serde_json::json!({"type": "string"}));
            }
            Value::Object(result)
        }
        _ => value.clone(),
    }
}

fn responses_profile() -> Arc<ProviderProfile> {
    let mut p = ProviderProfile::new("qaqh-responses-compatible");

    p.normalize.system_placement = mutil_ai::SystemPlacement::FirstToTopRestInPlace;

    p.capabilities.server_side_state = true;
    Arc::new(p)
}

fn build_adapter(
    provider: &ProviderConfig,
    model: &str,
    policy: &GateRetryPolicy,
) -> (EndpointAdapter, Arc<RetryHub>) {
    let full = build_responses_url(&provider.base_url, provider.responses_path.as_deref());
    let (base, path) = split_url(&full);
    let mut spec = EndpointSpec::new(
        ProtocolSurface::OpenAiResponses,
        base,
        path,

        provider.auth_style(),
    );
    spec.profile = ProfileSelector::Custom(responses_profile());
    let mut transport = TransportConfig::default();
    transport.user_agent = HeaderValue::from_static(qaqh_types::QAQH_USER_AGENT);
    let hub = Arc::new(RetryHub::new(policy.max_retries));
    transport.audit_sink = Some(hub.clone());
    transport.audit_config = mutil_ai::AuditConfig {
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

#[cfg(test)]
fn build_options(provider: &ProviderConfig, policy: &GateRetryPolicy) -> RequestOptions {
    build_options_with_user(provider, None, policy)
}

fn build_options_with_user(
    provider: &ProviderConfig,
    user_id: Option<&str>,
    policy: &GateRetryPolicy,
) -> RequestOptions {
    let mut options = RequestOptions::new();
    options.idle_timeout = Some(policy.idle_timeout);
    options.timeout = Some(REQUEST_TOTAL_TIMEOUT);
    options.response_limits = roomy_response_limits();
    let mut switches = ProviderRequestOptions::default();

    if let Some(ref pk) = provider.prompt_cache_key {
        switches.prompt_cache_key = Some(pk.clone());
    }
    options.provider_request = switches;
    apply_management_headers(provider, user_id, &mut options, false);

    for (name, value) in &provider.chatgpt_account_headers {
        insert_header(&mut options, name, value);
    }

    for (name, value) in &provider.deepseek_account_headers {
        insert_header(&mut options, name, value);
    }
    options
}

const SIWC_PLAN_FORBIDDEN_EXTRA_FIELDS: &[&str] = &[
    "background",
    "conversation",
    "max_output_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "multi_agent",
    "prompt",
    "prompt_cache_retention",
    "provider",
    "safety_identifier",
    "session_id",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "previous_response_id",
    "user",
];

fn apply_siwc_plan(provider: &ProviderConfig, request: &mut ChatRequest) {
    if !provider.responses_compat.siwc_plan {
        return;
    }
    request.max_output_tokens = None;
    request.server_tools.clear();
    for field in SIWC_PLAN_FORBIDDEN_EXTRA_FIELDS {
        request.extra_body.remove(*field);
    }
    strip_reasoning_content_for_plan(request);
}

fn strip_reasoning_content_for_plan(request: &mut ChatRequest) {
    for msg in &mut request.messages {
        for part in &mut msg.parts {
            if let Part::ProviderItem(item) = part
                && item
                    .provider_state
                    .data
                    .get("type")
                    .and_then(|v| v.as_str())
                    == Some("reasoning")
                && let Some(obj) = item.provider_state.data.as_object_mut()
            {
                obj.remove("content");
            }
        }
    }
}

fn build_request(
    provider: &ProviderConfig,
    projected: Vec<WireMessage>,
    tools: Option<Vec<ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    streaming: bool,
) -> ChatRequest {
    let compat = &provider.responses_compat;
    let mut request = ChatRequest::new(projected);
    let mut declarations: Vec<ToolDeclaration> = Vec::new();
    let specs: Vec<ToolSpec> = tools
        .unwrap_or_default()
        .into_iter()
        .filter_map(|td| {

            if compat.apply_patch_freeform && td.function.name == "apply_patch" {
                declarations.push(ToolDeclaration::Tool {
                    tool: ScopedToolDeclaration::Custom {
                        name: td.function.name,
                        description: String::new(),
                        format: CustomToolFormat::Text,
                    },
                });
                return None;
            }
            Some(ToolSpec::new(
                provider_function_name(&td.function.name, compat).to_string(),
                td.function.description,
                sanitize_openai_schema(&td.function.parameters),
            ))
        })
        .collect();
    request.tools = specs;
    if !declarations.is_empty() {
        request.tool_declarations = declarations;
    }

    if compat.web_search && !compat.siwc_plan {
        request.server_tools = vec![ServerTool::WebSearch];
    }

    let openrouter = crate::types::is_openrouter_endpoint(&provider.base_url);
    if max_tokens > 0 && !compat.siwc_plan {
        request.max_output_tokens = Some(max_tokens);
    }
    // OpenRouter `/api/v1/responses` 是无状态端点且很多上游模型（及 require_parameters=true 路由）
    // 不在 supported_parameters 中声明 OpenAI 专属的 store/parallel_tool_calls/include/user，
    // 非推理模型也不支持强制注入 reasoning。
    let openrouter_reasoning_off = effort.as_deref().is_none_or(|e| {
        matches!(
            e.trim().to_ascii_lowercase().as_str(),
            "" | "none" | "disable" | "disabled" | "off"
        )
    });
    let include_reasoning = !openrouter || !openrouter_reasoning_off;
    if include_reasoning {
        request.reasoning = Some(
            ReasoningConfig::new()
                .effort(clamp_effort(effort, compat.effort_max.as_str()))
                .summary(ReasoningSummary::Auto),
        );
        if compat.send_include && !openrouter {
            request.reasoning = request
                .reasoning
                .take()
                .map(|r| r.include_encrypted(true))
                .or_else(|| Some(ReasoningConfig::new().include_encrypted(true)));
        }
    }

    if !openrouter {
        request
            .extra_body
            .insert("store".into(), serde_json::json!(false));
    }
    if streaming {
        if !openrouter {
            request
                .extra_body
                .insert("parallel_tool_calls".into(), serde_json::json!(true));
        }

        if compat.supports_user
            && !compat.siwc_plan
            && !openrouter
            && let Some(uid) = user_id.as_deref().filter(|s| !s.is_empty())
        {
            request
                .extra_body
                .insert("user".into(), serde_json::json!(uid));
        }
    }
    apply_openrouter_provider_body(
        &mut request.extra_body,
        provider,
        user_id.as_deref(),
        !request.tools.is_empty(),
    );

    apply_siwc_plan(provider, &mut request);
    request
}

#[cfg(feature = "native-tool-plan")]
fn plan_declarations(
    plan: &ModelToolPlan,
    descriptions: &HashMap<String, String>,
) -> anyhow::Result<Vec<mutil_ai::ToolDeclaration>> {
    use mutil_ai::{CustomToolFormat, ScopedToolDeclaration as Scoped, ToolDeclaration};
    let mut declarations = Vec::new();
    for entry in plan.entries() {
        let name = entry.address.name.clone();
        let tool = match &entry.declaration {
            ModelToolDeclaration::Function {
                description,
                parameters,
                strict,
            } => Scoped::Function {
                tool: ToolSpec::new(name, description.clone(), parameters.clone()).strict(*strict),
            },
            ModelToolDeclaration::Custom {
                description,
                format,
            } => Scoped::Custom {
                name,
                description: description.clone(),
                format: match format {
                    CustomFormat::Text => CustomToolFormat::Text,
                    CustomFormat::Grammar { syntax, definition } => CustomToolFormat::Grammar {
                        syntax: syntax.clone(),
                        definition: definition.clone(),
                    },
                },
            },
        };
        if let Some(namespace) = &entry.address.namespace {
            if let Some(ToolDeclaration::Namespace { tools, .. }) = declarations
                .iter_mut()
                .find(|d| matches!(d, ToolDeclaration::Namespace { name, .. } if name == namespace))
            {
                tools.push(tool);
            } else {
                let description = descriptions
                    .get(namespace)
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("missing namespace description: {namespace}"))?;
                declarations.push(ToolDeclaration::Namespace {
                    name: namespace.clone(),
                    description: description.clone(),
                    tools: vec![tool],
                });
            }
        } else {
            declarations.push(ToolDeclaration::Tool { tool });
        }
    }
    mutil_ai::validate_tool_declarations(&declarations)?;
    Ok(declarations)
}

#[cfg(feature = "native-tool-plan")]
pub(super) fn adapt_native(
    call: &mutil_ai::NativeToolCall,
    plan: Option<&ModelToolPlan>,
) -> anyhow::Result<Vec<ContentBlock>> {
    call.validate_completed()?;
    let plan =
        plan.ok_or_else(|| anyhow::anyhow!("native tool call requires an explicit tool plan"))?;
    let payload = match &call.payload {
        mutil_ai::NativeToolPayload::RawText(text) => PlanPayload::RawText(text.clone()),
        mutil_ai::NativeToolPayload::JsonArguments(text) => {
            PlanPayload::JsonArguments(serde_json::from_str(text)?)
        }
    };
    let mut address = qaqh_tool_core::model_tool_plan::ModelToolAddress {
        kind: match call.kind {
            mutil_ai::NativeToolKind::Function => ModelToolKind::Function,
            mutil_ai::NativeToolKind::Custom => ModelToolKind::Custom,
        },
        namespace: call.namespace.clone(),
        name: call.name.clone(),
    };

    if address.namespace.is_none() && !plan.entries().iter().any(|e| e.address == address) {
        let default_address = qaqh_tool_core::model_tool_plan::ModelToolAddress {
            namespace: Some("functions".into()),
            ..address.clone()
        };
        if plan.entries().iter().any(|e| e.address == default_address) {
            address = default_address;
        }
    }
    let adapted = plan.adapt(PlanCall {
        address,
        call_id: call.call_id.clone(),
        item_id: call.item_id.clone(),
        payload,
        completion: PlanCompletion::Completed,
        provider_state: call.provider_state.as_ref().map(|s| s.data.clone()),
    })?;
    let mut item = call
        .provider_state
        .as_ref()
        .map(|state| state.data.clone())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    item["type"] = match call.kind {
        mutil_ai::NativeToolKind::Function => "function_call",
        mutil_ai::NativeToolKind::Custom => "custom_tool_call",
    }
    .into();
    item["name"] = call.name.clone().into();
    item["call_id"] = call.call_id.clone().into();
    item["status"] = "completed".into();
    if let Some(object) = item.as_object_mut() {
        object.remove("input");
        object.remove("arguments");
        object.remove("qaqh_native_call");
    }
    if call.kind == mutil_ai::NativeToolKind::Function && call.namespace.is_none() {
        item["qaqh_native_call"] = true.into();
    }
    if let Some(id) = &call.item_id {
        item["id"] = id.clone().into();
    }
    if let Some(ns) = &call.namespace {
        item["namespace"] = ns.clone().into();
    }
    match &call.payload {
        mutil_ai::NativeToolPayload::RawText(text) => item["input"] = text.clone().into(),
        mutil_ai::NativeToolPayload::JsonArguments(text) => item["arguments"] = text.clone().into(),
    }
    Ok(vec![
        ContentBlock::ToolUse {
            id: adapted.canonical.call_id,
            name: adapted.canonical.internal_tool_key,
            input: adapted.canonical.args,
        },
        ContentBlock::ResponseOutputItem { item },
    ])
}

#[cfg(not(feature = "native-tool-plan"))]
pub(super) fn adapt_native(
    _call: &mutil_ai::NativeToolCall,
    _plan: Option<&ModelToolPlan>,
) -> anyhow::Result<Vec<ContentBlock>> {
    Err(anyhow::anyhow!(
        "native tool call requires an explicit tool plan"
    ))
}

fn usage_to_info_responses(u: &WireUsage) -> UsageInfo {
    let input = u.input_tokens.unwrap_or(0) as u32;
    let output = u.output_tokens.unwrap_or(0) as u32;
    let cached_hit = u.cache_read_tokens.map(|v| v as u32);
    let reported = cached_hit.is_some();
    usage::normalize(
        usage::UsageSeed {
            prompt_tokens: input,
            completion_tokens: output,
            total_tokens: u.total_tokens.map(|v| v as u32),
            cache_hit_tokens: cached_hit.unwrap_or(0),
            cache_miss_tokens: if reported {
                input.saturating_sub(cached_hit.unwrap_or(0))
            } else {
                0
            },
            cache_reported: reported,
            reasoning_tokens: u.reasoning_tokens.unwrap_or(0) as u32,
        },
        u.raw.as_ref(),
    )
}

fn server_tool_status_name(state: ServerToolState) -> &'static str {
    match state {
        ServerToolState::InProgress => "in_progress",
        ServerToolState::Completed => "completed",
        ServerToolState::Failed => "failed",
        ServerToolState::Unknown => "in_progress",
    }
}

#[derive(Default)]
struct Resps {
    text: String,
    reasoning: String,

    reasoning_kind: Option<qaqh_types::ReasoningKind>,
    tools: HashMap<usize, (String, String, String)>,

    tool_progress: HashMap<usize, usize>,
    had_native_output: bool,
    usage: Option<UsageInfo>,
}

impl Resps {
    fn emit_tool_progress(&mut self, index: usize, on_event: &mut (dyn FnMut(StreamEvent) + Send)) {
        let Some((id, name, args)) = self.tools.get(&index) else {
            return;
        };
        if id.is_empty() || name.is_empty() {
            return;
        }
        let previous = self.tool_progress.get(&index).copied();
        let sent = previous.unwrap_or(0);
        if previous.is_some() && args.len() <= sent {
            return;
        }

        on_event(StreamEvent::ToolCallProgress {
            index,
            id: id.clone(),
            name: name.clone(),
            args_chunk: args.get(sent..).unwrap_or_default().to_string(),
        });
        self.tool_progress.insert(index, args.len());
    }

    fn had_output(&self) -> bool {
        !self.text.is_empty()
            || !self.reasoning.is_empty()
            || !self.tools.is_empty()
            || self.had_native_output
    }
}

async fn consume(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
    provider: &ProviderConfig,
    hub: &RetryHub,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
    plan: Option<&ModelToolPlan>,
) -> Outcome {
    let compat = provider.responses_compat.clone();
    let mut stream = match adapter.stream_with(request, options).await {
        Ok(s) => s,
        Err(e) => {
            hub.drain(&mut *on_event);
            if matches!(e, SdkError::Cancelled) {
                return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
            }
            let msg = log_and_emit_sdk_error("Responses", &e, &provider.api_key, on_event);
            return Outcome::Fatal(anyhow::anyhow!("{msg}"));
        }
    };
    hub.drain(&mut *on_event);

    let mut resp = Resps::default();
    let mut interrupted: Option<String> = None;
    let mut native_calls = HashMap::new();

    loop {
        if is_cancelled(cancel) {
            return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
        }
        let Some(next) = stream.next().await else {
            break;
        };
        match next {
            Ok(SdkEvent::Start { .. }) => {}
            Ok(SdkEvent::TextDelta { text }) => {
                if !text.is_empty() {
                    resp.text.push_str(&text);
                    on_event(StreamEvent::ContentDelta(text));
                }
            }
            Ok(SdkEvent::ReasoningDelta { kind, text }) => {
                let kind = stored_reasoning_kind(kind);
                if !text.is_empty() && kind.is_displayable() {
                    if resp.reasoning_kind.is_none() {
                        resp.reasoning_kind = Some(kind);
                    }
                    resp.reasoning.push_str(&text);
                    on_event(StreamEvent::ReasoningDelta { kind, text });
                }
            }
            Ok(SdkEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            }) => {
                let entry = resp
                    .tools
                    .entry(index)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));

                let named = name.as_deref().is_some_and(|n| !n.is_empty());
                if named {
                    adopt_identity(&mut entry.0, id.as_deref());
                    let canonical = name
                        .as_deref()
                        .map(|n| {
                            if plan.is_some() {
                                n.to_string()
                            } else {
                                canonical_function_name(n, &compat)
                            }
                        })
                        .unwrap_or_default();
                    adopt_identity(&mut entry.1, Some(canonical.as_str()));
                }
                entry.2.push_str(&arguments_delta);
                resp.emit_tool_progress(index, on_event);
            }
            Ok(SdkEvent::ToolCallProgress {
                index,
                id,
                name,
                arguments_so_far,
            }) => {
                let entry = resp
                    .tools
                    .entry(index)
                    .or_insert_with(|| (String::new(), String::new(), String::new()));

                adopt_identity(&mut entry.0, id.as_deref());
                let canonical = name
                    .as_deref()
                    .map(|n| {
                        if plan.is_some() {
                            n.to_string()
                        } else {
                            canonical_function_name(n, &compat)
                        }
                    })
                    .unwrap_or_default();
                adopt_identity(&mut entry.1, Some(canonical.as_str()));

                if arguments_so_far.len() > entry.2.len() {
                    entry.2 = arguments_so_far;
                }
                resp.emit_tool_progress(index, on_event);
            }
            Ok(SdkEvent::NativeToolProgress {
                index,
                item_id,
                call_id,
                name,
                delta,
                input_so_far,
            }) => {
                resp.had_native_output = true;
                on_event(StreamEvent::NativeToolProgress {
                    index,
                    item_id,
                    call_id,
                    name,
                    delta,
                    input_so_far,
                });
            }
            Ok(SdkEvent::NativeToolCompleted { index, call }) => {
                resp.had_native_output = true;
                native_calls.insert(index, call);
            }
            Ok(SdkEvent::ServerToolStatus { state, .. }) => {
                on_event(StreamEvent::WebSearchStatus(
                    server_tool_status_name(state).to_string(),
                ));
            }
            Ok(SdkEvent::Usage { usage }) => {
                let u = usage_to_info_responses(&usage);
                resp.usage = Some(u.clone());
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

                if response.raw.is_array() {
                    if plan.is_some() {
                        return Outcome::Fatal(anyhow::anyhow!(
                            "native tool plan stream lacks a terminal response"
                        ));
                    }
                    interrupted = Some("upstream closed stream before terminal event".to_string());
                    break;
                }

                let frames: Vec<(usize, String, String, String)> = response
                    .message
                    .parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, part)| match part {
                        Part::ToolCall(call) if !call.name.is_empty() => Some((
                            i,
                            call.id.clone().unwrap_or_default(),
                            canonical_function_name(&call.name, &compat),
                            serde_json::to_string(&call.arguments).unwrap_or_default(),
                        )),
                        _ => None,
                    })
                    .collect();
                for (index, id, name, args_chunk) in frames {
                    if let Some((slot, (_, _, streamed_args))) = resp
                        .tools
                        .iter()
                        .find(|(_, (known_id, _, _))| known_id == &id)
                    {
                        if let Some(sent) = resp.tool_progress.get(slot) {

                            if *sent == 0 && streamed_args.is_empty() {
                                on_event(StreamEvent::ToolCallProgress {
                                    index: *slot,
                                    id,
                                    name,
                                    args_chunk,
                                });
                            }
                            continue;
                        }
                    }
                    on_event(StreamEvent::ToolCallProgress {
                        index,
                        id,
                        name,
                        args_chunk,
                    });
                }

                let stop = match finish_reason {
                    Some(fr) => Some(fr),
                    None => Some("stop".to_string()),
                };
                if resp.usage.is_none()
                    && let Some(usage) = response.usage.as_ref()
                {
                    resp.usage = Some(usage_to_info_responses(usage));
                }
                let blocks = match assemble_terminal_blocks(
                    &response,
                    &resp.tools,
                    native_calls,
                    &compat,
                    plan,
                ) {
                    Ok(blocks) => blocks,
                    Err(e) => return Outcome::Fatal(e),
                };
                on_event(StreamEvent::Done {
                    raw_message: Message {
                        msg_id: None,
                        role: "assistant".into(),
                        name: None,
                        content: blocks,
                    },
                    usage: resp.usage.clone(),
                    stop_reason: stop,
                });
                return Outcome::Completed;
            }
            Err(e) => {
                if matches!(e, SdkError::Cancelled) {
                    return Outcome::Fatal(anyhow::anyhow!("cancelled by user"));
                }

                if let SdkError::ProviderStream(raw) = &e
                    && let Some(term) = interpret_provider_stream(raw, &compat)
                {
                    if plan.is_some() {
                        return Outcome::Fatal(anyhow::anyhow!(
                            "native tool plan response terminated incompletely"
                        ));
                    }
                    if term.is_failed {
                        log::error!("[gate] Responses stream terminal failure: {}", term.failure_message);
                        on_event(StreamEvent::Error {
                            kind: e.kind(),
                            message: term.failure_message.clone(),
                        });
                        return Outcome::Fatal(anyhow::anyhow!(term.failure_message));
                    }
                    if resp.usage.is_none() {
                        resp.usage = term.usage.clone();
                    }
                    if let Some(u) = term.usage.clone() {
                        on_event(StreamEvent::UsageUpdate(u));
                    }

                    let mut blocks: Vec<ContentBlock> = Vec::new();
                    if !resp.reasoning.is_empty() {
                        blocks.push(ContentBlock::Reasoning {
                            reasoning: std::mem::take(&mut resp.reasoning),
                            kind: resp.reasoning_kind,
                        });
                    }
                    if !resp.text.is_empty() {
                        let text = std::mem::take(&mut resp.text);
                        blocks.push(ContentBlock::text(&text));
                    }
                    blocks.extend(term.raw_message.content);

                    reconcile_streamed_tool_calls(&mut blocks, &resp.tools);
                    on_event(StreamEvent::Done {
                        raw_message: Message {
                            msg_id: None,
                            role: "assistant".into(),
                            name: None,
                            content: blocks,
                        },
                        usage: resp.usage.clone(),
                        stop_reason: term.stop_reason,
                    });
                    return Outcome::Completed;
                }
                if !matches!(
                    e.kind(),
                    mutil_ai::ErrorKind::Connection | mutil_ai::ErrorKind::Timeout
                ) {
                    let msg = log_and_emit_sdk_error("Responses", &e, &provider.api_key, on_event);
                    return Outcome::Fatal(anyhow::anyhow!(msg));
                }

                log::warn!("[gate] Responses stream error ({:?}): {}", e.kind(), e);
                on_event(StreamEvent::Error {
                    kind: e.kind(),
                    message: e.to_string(),
                });
                interrupted = Some(e.to_string());
                break;
            }
        }
    }

    if resp.had_output() {

        if plan.is_some() {
            return Outcome::Fatal(anyhow::anyhow!("native tool plan stream interrupted"));
        }
        let why = interrupted.unwrap_or_else(|| "upstream closed stream mid-content".to_string());
        log::warn!("Responses SSE interrupted mid-stream: {why}");
        return Outcome::Fatal(anyhow::anyhow!("{why}"));
    }
    if let Some(why) = interrupted {
        log::warn!("Responses stream ended with no content (will retry): {why}");
    }
    Outcome::EmptyStream
}

async fn run_sdk_stream(
    adapter: &EndpointAdapter,
    request: &ChatRequest,
    options: &RequestOptions,
    provider: &ProviderConfig,
    hub: &RetryHub,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
    plan: Option<&ModelToolPlan>,
) -> Outcome {
    let watch = CancelWatch::start(cancel);
    let mut options = options.clone();
    options.cancellation = Some(watch.token().clone());
    consume(
        adapter, request, &options, provider, hub, cancel, on_event, plan,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn chat_stream_responses(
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
    let projected = project_responses_messages(&messages, &provider.responses_compat);

    if projected.iter().all(|m| m.role == Role::System) {
        log::warn!("responses: input 为空（无任何可投影消息），本地短路，不发请求");
        on_event(empty_request_noop_done_event());
        return Ok(());
    }
    let policy = GateRetryPolicy::from_spec(provider.retry.as_ref());
    let options = build_options_with_user(provider, user_id.as_deref(), &policy);
    let request = build_request(
        provider, projected, tools, max_tokens, effort, user_id, true,
    );
    let (adapter, hub) = build_adapter(provider, model, &policy);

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
            &adapter, &request, &options, provider, &hub, cancel, &mut traced, None,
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

#[cfg(feature = "native-tool-plan")]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn chat_stream_responses_plan(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    plan: &ModelToolPlan,
    descriptions: &HashMap<String, String>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {
    let declarations = plan_declarations(plan, descriptions)?;
    let projected = project_responses_messages(&messages, &provider.responses_compat);
    if projected.iter().all(|m| m.role == Role::System) {
        on_event(empty_request_noop_done_event());
        return Ok(());
    }
    let policy = GateRetryPolicy::from_spec(provider.retry.as_ref());
    let options = build_options_with_user(provider, user_id.as_deref(), &policy);
    let mut request = build_request(provider, projected, None, max_tokens, effort, user_id, true);
    request.tool_declarations = declarations;
    let (adapter, hub) = build_adapter(provider, &provider.model, &policy);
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
            provider,
            &hub,
            cancel,
            &mut traced,
            Some(plan),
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
mod tests;
