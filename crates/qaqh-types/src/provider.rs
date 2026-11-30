
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct OpenRouterProviderRouting {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_fallbacks: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_parameters: Option<bool>,
}

impl OpenRouterProviderRouting {
    pub fn is_empty(&self) -> bool {
        self.only.is_empty()
            && self.allow_fallbacks.is_none()
            && self.order.is_empty()
            && self.ignore.is_empty()
            && self.require_parameters.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ModelSelectionOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_web_search: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_routing: Option<OpenRouterProviderRouting>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ModelSelection {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default)]
    pub options: ModelSelectionOptions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum SettingValue<T> {
    Use { value: T },
    Inherit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ModelCapabilities {
    #[serde(default)]
    pub tool_calls: bool,
    #[serde(default)]
    pub image_input: bool,
    #[serde(default)]
    pub native_web_search: bool,
    #[serde(default)]
    pub reasoning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum UserSendMode {

    #[default]
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "lowercase")]
pub enum Wire {

    #[default]
    #[serde(rename = "chat")]
    Chat,

    Responses,

    #[serde(rename = "messages")]
    Messages,

    Gemini,
}

impl Wire {

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Gemini => "gemini",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "chat" => Some(Self::Chat),
            "responses" => Some(Self::Responses),
            "messages" => Some(Self::Messages),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum ThinkingParamMode {

    #[default]
    OpenAi,

    QwenEnableThinking,

    MiniMaxAdaptive,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub enum CacheTokenField {

    #[default]
    PromptCacheHitTokens,

    PromptDetailsCached,

    UsageCachedTokens,

    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum CacheUsageSemantics {

    #[default]
    Auto,

    Inclusive,

    Exclusive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct RetrySpec {

    #[serde(default)]
    pub max_retries: u32,

    #[serde(default)]
    pub base_delay_secs: u64,

    #[serde(default)]
    pub max_delay_secs: u64,

    #[serde(default)]
    pub idle_timeout_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ApplyPatchInputFormat {

    #[default]
    FunctionJson,

    CodexCustom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ResponsesToolLayout {

    #[default]
    Flat,

    FunctionsNamespace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ApplyPatchCustomGrammar {

    #[default]
    None,

    CodexLark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct EndpointCompat {

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,

    #[serde(default)]
    pub thinking_mode: ThinkingParamMode,

    #[serde(default)]
    pub cache_field: CacheTokenField,

    #[serde(default)]
    pub cache_usage_semantics: CacheUsageSemantics,

    #[serde(default)]
    pub include_stream_usage: bool,

    #[serde(default)]
    pub official_web_tools: bool,

    #[serde(default = "default_true")]
    pub supports_thinking: bool,

    #[serde(default)]
    pub thinking_budget_large: bool,

    #[serde(default = "default_true")]
    pub supports_reasoning_effort: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_allowlist: Option<Vec<String>>,

    #[serde(default)]
    pub tool_call_content_null: bool,

    #[serde(default = "default_true")]
    pub supports_reasoning_content: bool,

    #[serde(default)]
    pub require_provider_parameters: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub do_sample: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id_mode: Option<UserSendMode>,

    #[serde(default)]
    pub send_request_context: bool,

    #[serde(default = "default_true")]
    pub responses_web_search: bool,

    #[serde(default = "default_true")]
    pub responses_echo_web_search_call: bool,

    #[serde(default = "default_true")]
    pub responses_send_include: bool,

    #[serde(default = "default_effort_max")]
    pub responses_effort_max: String,

    #[serde(default = "default_true")]
    pub responses_supports_user: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub responses_search_function_alias: Option<String>,

    #[serde(default = "default_true")]
    pub responses_echo_reasoning_content: bool,

    #[serde(default)]
    pub responses_siwc_plan: bool,

    #[serde(default)]
    pub apply_patch_input_format: ApplyPatchInputFormat,

    #[serde(default)]
    pub responses_tool_layout: ResponsesToolLayout,

    #[serde(default)]
    pub apply_patch_custom_grammar: ApplyPatchCustomGrammar,

    #[serde(default)]
    pub qwen4_max_thinking_optimization: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetrySpec>,
}

fn default_true() -> bool {
    true
}

fn default_effort_max() -> String {
    "high".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {

    #[default]
    ApiKey,

    ChatgptPlan,

    DeepseekAccount,
}

impl Default for EndpointCompat {
    fn default() -> Self {
        Self {
            path: None,
            thinking_mode: ThinkingParamMode::default(),
            cache_field: CacheTokenField::default(),
            cache_usage_semantics: CacheUsageSemantics::default(),
            include_stream_usage: false,
            official_web_tools: false,
            supports_thinking: true,
            thinking_budget_large: false,
            supports_reasoning_effort: true,
            effort_allowlist: None,
            tool_call_content_null: false,
            supports_reasoning_content: true,
            require_provider_parameters: false,
            do_sample: None,
            user_id_mode: None,
            send_request_context: false,
            responses_web_search: true,
            responses_echo_web_search_call: true,
            responses_send_include: true,
            responses_effort_max: "high".into(),
            responses_supports_user: true,
            responses_search_function_alias: None,
            responses_echo_reasoning_content: true,
            responses_siwc_plan: false,
            apply_patch_input_format: ApplyPatchInputFormat::FunctionJson,
            responses_tool_layout: ResponsesToolLayout::Flat,
            apply_patch_custom_grammar: ApplyPatchCustomGrammar::None,
            qwen4_max_thinking_optimization: false,
            retry: None,
        }
    }
}

impl EndpointCompat {

    pub fn path_for(&self, wire: Wire) -> String {
        self.path.clone().unwrap_or_else(|| match wire {
            Wire::Chat => "/chat/completions".to_string(),
            Wire::Responses => "/responses".to_string(),
            Wire::Messages => "/v1/messages".to_string(),
            Wire::Gemini => "/models/{model}:generateContent".to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_round_trips_through_its_stable_name() {
        #[derive(Deserialize)]
        struct Row {
            wire: Wire,
        }
        for (wire, name) in [
            (Wire::Chat, "chat"),
            (Wire::Responses, "responses"),
            (Wire::Messages, "messages"),
            (Wire::Gemini, "gemini"),
        ] {
            assert_eq!(wire.as_str(), name);
            assert_eq!(Wire::parse(name), Some(wire));
            let row: Row = toml::from_str(&format!("wire = \"{name}\"")).expect(name);
            assert_eq!(row.wire, wire);
        }

        for legacy in [
            "openai",
            "openai-compatible",
            "chat_completions",
            "anthropic",
            "claude",
        ] {
            assert_eq!(Wire::parse(legacy), None, "parse must reject: {legacy}");
            assert!(
                toml::from_str::<Row>(&format!("wire = \"{legacy}\"")).is_err(),
                "serde must reject: {legacy}"
            );
        }
        assert_eq!(Wire::parse("google"), None);
        assert_eq!(Wire::parse("unknown"), None);
        assert_eq!(Wire::default(), Wire::Chat);
    }

    #[test]
    fn compat_needs_no_declaration_to_use_wire_defaults() {
        let compat: EndpointCompat = toml::from_str("").expect("empty table");
        assert!(compat.supports_thinking);
        assert_eq!(compat.responses_effort_max, "high");
        assert_eq!(compat.path, None);
        assert!(compat.retry.is_none());
    }

    #[test]
    fn compat_round_trips_without_losing_overrides() {
        let source = r#"
path = "/api/v1/messages"
thinking_mode = "MiniMaxAdaptive"
cache_field = "UsageCachedTokens"
responses_effort_max = "max"
[retry]
max_retries = 3
idle_timeout_secs = 60
"#;
        let compat: EndpointCompat = toml::from_str(source).expect("parse");
        assert_eq!(compat.path.as_deref(), Some("/api/v1/messages"));
        assert_eq!(compat.thinking_mode, ThinkingParamMode::MiniMaxAdaptive);
        assert_eq!(compat.cache_field, CacheTokenField::UsageCachedTokens);

        let written = toml::to_string(&compat).expect("serialize");
        let back: EndpointCompat = toml::from_str(&written).expect("reparse");
        assert_eq!(back.responses_effort_max, "max");
        assert_eq!(
            back.retry,
            Some(RetrySpec {
                max_retries: 3,
                idle_timeout_secs: 60,
                ..Default::default()
            })
        );
    }

    #[test]
    fn path_for_prefers_the_override_then_the_wire_suffix() {
        assert_eq!(
            EndpointCompat::default().path_for(Wire::Responses),
            "/responses"
        );
        assert_eq!(
            EndpointCompat::default().path_for(Wire::Gemini),
            "/models/{model}:generateContent"
        );
        let compat = EndpointCompat {
            path: Some("/v1/inner/responses".into()),
            ..Default::default()
        };
        assert_eq!(compat.path_for(Wire::Chat), "/v1/inner/responses");
    }
}
