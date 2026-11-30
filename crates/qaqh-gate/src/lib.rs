
#![cfg_attr(not(test), forbid(unsafe_code))]
mod cache_diag;
mod chat_sdk;
mod gemini_sdk;
mod messages_sdk;
mod request_context;
mod responses_sdk;
mod sdk_common;
pub mod tool_parser;
mod transport;
mod types;
mod usage;
mod usage_semantics;

pub use anyhow::Error as GateError;
#[cfg(feature = "native-tool-plan")]
pub use qaqh_tool_core::model_tool_plan::ModelToolPlan;
pub use request_context::RequestContext;
pub use transport::RetryPolicy;
pub use types::{
    ErrorKind, ProviderConfig, ProviderKind, ResponsesCompat, StreamEvent, is_openrouter_endpoint,
};

use qaqh_types::{Message, ToolDef};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[cfg(feature = "native-tool-plan")]
#[allow(clippy::too_many_arguments)]
pub async fn chat_stream_responses_with_plan(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    plan: &ModelToolPlan,
    namespace_descriptions: &std::collections::HashMap<String, String>,
    max_tokens: u32,
    effort: Option<String>,
    user_id: Option<String>,
    cancel: Option<&Arc<AtomicBool>>,
    on_event: &mut (dyn FnMut(StreamEvent) + Send),
) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(provider.kind, ProviderKind::Responses),
        "native tool plans require Responses"
    );
    responses_sdk::chat_stream_responses_plan(
        provider,
        messages,
        plan,
        namespace_descriptions,
        max_tokens,
        effort,
        user_id,
        cancel,
        on_event,
    )
    .await
}

#[allow(clippy::string_slice)]
#[allow(clippy::too_many_arguments)]
pub async fn chat_stream(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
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
    let mut last_usage: Option<qaqh_types::UsageInfo> = None;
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
                max_tokens,
                effort,
                user_id,
                cancel,
                &mut observed,
            )
            .await
        }
        ProviderKind::Chat => {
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
