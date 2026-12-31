#![feature(portable_simd)]
#![cfg_attr(not(test), forbid(unsafe_code))]

mod adapter;
mod audit;
mod cache_diag;
mod cancel;
mod chat_sdk;
mod error;
mod gateway;
mod gemini_sdk;
pub mod headers;
pub mod lenient;
mod messages_dialect;
mod messages_sdk;
pub use qaqh_tool_core::model;
pub mod models_probe;
mod native_tool_stream;
mod normalize;
mod profile;
mod report;
mod request_context;
mod responses_sdk;
pub mod retry;
mod sdk_common;
mod security;
mod sse;
pub mod stream;
pub mod tool_parser;
mod transform;
mod transport;
mod types;
mod usage;
mod usage_semantics;

pub use adapter::{
    Anthropic, AnthropicMessages, EndpointAdapter, Gemini, GeminiGenerateContent, ModelAdapter,
    OpenAI, OpenAIChat, OpenAICompatible, OpenAIResponses,
};
pub use anyhow::Error as GateError;
pub use audit::{
    AuditConfig, AuditEvent, AuditOutcome, AuditSink, AuditStats, AuditStatsSnapshot, ByteCounts,
    FirstTokenKind, ProfileAuditSnapshot, RequestTiming, bounded_audit_channel,
};
pub use cancel::CancellationToken;
pub use error::{Error, ErrorKind, ProviderErrorInfo, Result};
pub use gateway::{
    ProviderConfig, ProviderKind, ResponsesCompat, StreamEvent, is_bigmodel_endpoint,
    is_openrouter_endpoint,
};
pub use headers::{
    ClientInfo, HeaderInjector, HeaderPolicy, RequestOptions, SDK_USER_AGENT, TransportConfig,
    apply_headers,
};
pub use native_tool_stream::{CustomToolAccumulator, NativeToolIdentity};
pub use normalize::{
    ExternalRole, MissingToolResultPolicy, NormalizeAction, NormalizeOptions, NormalizeReport,
    NormalizeStats, NormalizedChat, NormalizedMessage, OrphanToolResultPolicy, Protocol,
    SystemPlacement, normalize, normalize_with_options,
};
pub use profile::{
    AuthStyle, Capabilities, EffortMapping, EndpointSpec, MaxTokensSemantics, ModelMatcher,
    ModelProfile, NormalizeProfile, ProfileId, ProfileRegistry, ProfileSelector, ProtocolSurface,
    ProviderProfile, ProviderRequestOptions, ReasoningAliases, ReasoningCapabilities,
    ReasoningProfile, ReasoningReplayPolicy, RequestProfile, StreamCapabilities, StreamProfile,
    StreamTerminal, ThinkingRequestProfile, ToolCallContentMode, ToolCallIdPolicy,
    ToolCapabilities, ToolProfile, UsagePlacement, UsageProfile,
};
pub use report::{CompletionReport, WireAction, WireFeature, WireReport};
pub use request_context::RequestContext;
pub use retry::{
    RetryDirective, RetryProvider, RetrySource, parse_retry_after, parse_retry_after_at,
    parse_retry_headers, parse_retry_headers_at, retry_async,
};
pub use security::ResponseLimits;
pub use sse::{SseError, SseEvent, SseMessage, SseParser, SseUtf8Policy, TailPolicy};
pub use stream::{ModelStream, StreamError, StreamReconnectPolicy, collect_stream, next_event};
pub use transform::RequestTransform;
pub use transport::RetryPolicy;
pub use qaqh_tool_core::model::{
    ContentPart, ImageDetail, ImageUrl, Message, NativeToolCall, NativeToolCompletion,
    NativeToolKind, NativeToolPayload, ProviderState, ProviderStateFormat, Reasoning,
    ReasoningKind, Role, ServerItem, ServerToolState, ToolCall,
};
pub use models_probe::{ProbedModel, build_models_url, parse_models_payload, probe_models};
pub use types::{
    ChatRequest, ChatResponse, CustomToolFormat, ReasoningConfig, ReasoningEffort, ReasoningMode,
    ReasoningSummary, ResponseFormat, ResponseMetadata, ScopedToolDeclaration, ServerTool,
    ToolChoice, ToolDeclaration, ToolSpec, Usage, validate_tool_declarations,
};

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[allow(clippy::string_slice)]
#[allow(clippy::too_many_arguments)]
pub async fn chat_stream(
    provider: &ProviderConfig,
    messages: Vec<model::Message>,
    tools: Option<Vec<qaqh_tool_core::ToolDef>>,
    deferred_tools: Option<Vec<qaqh_tool_core::ToolDef>>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {
    let diag = cache_diag::begin(
        provider,
        &messages,
        tools.as_deref(),
        max_tokens,
        effort.as_deref(),
        user_id.as_deref(),
    );
    let mut last_usage: Option<qaqh_config_schema::provider::ProviderUsage> = None;
    let mut observed = |event: StreamEvent| {
        match &event {
            StreamEvent::Done {
                usage: Some(usage), ..
            }
            | StreamEvent::UsageUpdate(usage) => {
                last_usage = Some(usage.clone());
            }
            _ => {}
        }
        on_event(event);
    };
    let result = match provider.kind {
        ProviderKind::Responses => {
            responses_sdk::chat_stream_responses(
                provider,
                &provider.model,
                messages,
                tools,
                deferred_tools,
                max_tokens,
                effort,
                user_id,
                cancel,
                &mut observed,
            )
            .await
        }
        ProviderKind::Messages => {
            messages_sdk::chat_stream_messages(
                provider,
                &provider.model,
                messages,
                tools,
                deferred_tools,
                max_tokens,
                effort,
                user_id,
                cancel,
                &mut observed,
            )
            .await
        }
        ProviderKind::Chat => {
            if provider.deferred_tools_mode != qaqh_config_schema::provider::DeferredToolsMode::AppendTools
                || deferred_tools.as_ref().is_some_and(|list| !list.is_empty())
            {
                return Err(anyhow::anyhow!(
                    "chat wire only supports append_tools deferred loading, got {:?}",
                    provider.deferred_tools_mode
                ));
            }
            chat_sdk::chat_stream_chat(
                provider,
                &provider.model,
                messages,
                tools,
                max_tokens,
                effort,
                user_id,
                cancel,
                &mut observed,
            )
            .await
        }
        ProviderKind::Gemini => {
            if provider.deferred_tools_mode != qaqh_config_schema::provider::DeferredToolsMode::AppendTools
                || deferred_tools.as_ref().is_some_and(|list| !list.is_empty())
            {
                return Err(anyhow::anyhow!(
                    "gemini wire only supports append_tools deferred loading, got {:?}",
                    provider.deferred_tools_mode
                ));
            }
            gemini_sdk::chat_stream_gemini(
                provider,
                &provider.model,
                messages,
                tools,
                max_tokens,
                effort,
                user_id,
                cancel,
                &mut observed,
            )
            .await
        }
    };
    if let Some(pending) = diag {
        pending.finish(last_usage.as_ref());
    }
    result
}