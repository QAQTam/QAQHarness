
pub use crate::ErrorKind;

use qaqh_tool_core::model::{Message, ReasoningKind};
use qaqh_config_schema::provider::{CacheTokenField, ThinkingParamMode};

pub const EFFORT_LADDER: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];

const EFFORT_OFF: [&str; 6] = ["none", "minimal", "disable", "disabled", "off", ""];

pub fn normalize_reasoning_effort(effort: Option<&str>) -> Option<String> {
    let e = effort?;
    if EFFORT_OFF.contains(&e) {
        Some("low".to_string())
    } else {
        Some(e.to_string())
    }
}

pub fn clamp_effort_to_allowlist(effort: &str, allowlist: &[String]) -> String {
    let ladder_idx = |v: &str| EFFORT_LADDER.iter().position(|x| *x == v);
    let known: Vec<(usize, String)> = allowlist
        .iter()
        .filter_map(|a| ladder_idx(a).map(|i| (i, a.clone())))
        .collect();
    if known.is_empty() {
        return effort.to_string();
    }
    let pick = |want: usize| -> String {
        known
            .iter()
            .min_by(|a, b| {
                let da = a.0.abs_diff(want);
                let db = b.0.abs_diff(want);
                da.cmp(&db).then(b.0.cmp(&a.0))
            })
            .map(|(_, v)| v.clone())
            .expect("known non-empty")
    };
    match ladder_idx(effort) {
        Some(want) => pick(want),

        None => known
            .iter()
            .max_by_key(|(i, _)| *i)
            .map(|(_, v)| v.clone())
            .expect("known non-empty"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProviderKind {

    Chat,

    Responses,

    Messages,

    Gemini,
}

impl ProviderKind {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "chat" | "openai" | "openai-compatible" => Self::Chat,
            "responses" => Self::Responses,
            "messages" | "anthropic" | "claude" => Self::Messages,
            "gemini" => Self::Gemini,
            _ => Self::Chat,
        }
    }
}

pub const OPENCODE_CLIENT_ID: &str = "cli";

pub const OPENCODE_CLIENT_VERSION: &str = "1.18.22";

#[derive(Debug, Clone, PartialEq)]
pub struct OpencodeHeaders {

    pub session_id: String,

    pub request_id: String,
}

impl OpencodeHeaders {

    pub fn derive(session_id: &str, tag: &str) -> Self {
        Self {
            session_id: derive_opencode_id("ses", session_id),
            request_id: derive_opencode_id("msg", tag),
        }
    }
}

fn derive_opencode_id(prefix: &str, key: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut a = DefaultHasher::new();
    prefix.hash(&mut a);
    key.hash(&mut a);
    let hi = a.finish();
    let mut b = DefaultHasher::new();
    b.write(key.as_bytes());
    b.write_u8(0x5a);
    let lo = b.finish();

    let time_hex = format!("{:012x}", hi & 0xFFFF_FFFF_FFFF);

    const CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut state = lo;
    let mut rand_part = String::with_capacity(14);
    for _ in 0..14 {
        rand_part.push(CHARS[(state % 62) as usize] as char);
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
    }
    format!("{prefix}_{time_hex}{rand_part}")
}

pub const OPENROUTER_HTTP_REFERER: &str = "https://github.com/QAQTam/qaqh-backend";
pub const OPENROUTER_TITLE: &str = "QAQHarness";
pub const OPENROUTER_CATEGORIES: &str = "programming-app,cli-agent";

fn host_matches_domain(base_url: &str, domains: &[&str]) -> bool {
    let Ok(parsed) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    domains.iter().any(|domain| {
        host_lower == *domain
            || host_lower
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub fn is_openrouter_endpoint(base_url: &str) -> bool {
    host_matches_domain(base_url, &["openrouter.ai"])
}

pub fn is_bigmodel_endpoint(base_url: &str) -> bool {
    host_matches_domain(base_url, &["bigmodel.cn", "z.ai"])
}

pub fn is_kimi_endpoint(base_url: &str) -> bool {
    host_matches_domain(base_url, &["moonshot.cn"])
}

pub fn is_volcengine_endpoint(base_url: &str) -> bool {
    host_matches_domain(base_url, &["volces.com"])
}

pub fn is_native_exclusive_messages_endpoint(base_url: &str) -> bool {
    host_matches_domain(
        base_url,
        &[
            "anthropic.com",
            "qianwenaiapi.com",
            "dashscope.aliyuncs.com",
            "dashscope-intl.aliyuncs.com",
            "dashscope-us.aliyuncs.com",
            "maas.aliyuncs.com",
            "moonshot.cn",
            "volces.com",
        ],
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthHeader {

    pub header: reqwest::header::HeaderName,

    pub value_prefix: Option<String>,
}

#[derive(Clone)]
pub struct ProviderConfig {
    pub send_request_context: bool,
    pub request_context: Option<crate::RequestContext>,
    pub kind: ProviderKind,
    pub base_url: String,
    pub api_key: String,

    pub auth_header: Option<AuthHeader>,

    pub chatgpt_account_headers: Vec<(String, String)>,

    pub deepseek_account_headers: Vec<(String, String)>,
    pub model: String,
    pub user_id_mode: Option<qaqh_config_schema::provider::UserSendMode>,

    pub chat_path: Option<String>,
    pub responses_path: Option<String>,
    pub anthropic_path: Option<String>,

    pub gemini_path: Option<String>,
    pub thinking_mode: ThinkingParamMode,
    pub cache_field: CacheTokenField,

    pub cache_usage_semantics: qaqh_config_schema::provider::CacheUsageSemantics,
    pub include_stream_usage: bool,
    pub supports_thinking: bool,

    pub thinking_budget_large: bool,
    pub supports_reasoning_effort: bool,

    pub effort_allowlist: Option<Vec<String>>,
    pub tool_call_content_null: bool,
    pub supports_reasoning_content: bool,
    pub require_provider_parameters: bool,
    pub qwen4_max_thinking_optimization: bool,

    pub deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode,

    pub do_sample: Option<bool>,

    pub responses_compat: ResponsesCompat,

    pub prompt_cache_key: Option<String>,

    pub opencode_headers: Option<OpencodeHeaders>,

    pub custom_headers: Vec<(String, String)>,

    pub openrouter_routing: Option<qaqh_config_schema::provider::OpenRouterProviderRouting>,

    pub retry: Option<qaqh_config_schema::provider::RetrySpec>,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderConfig")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    "<empty>"
                } else {
                    "<redacted>"
                },
            )
            .field(
                "auth_header",
                &self.auth_header.as_ref().map(|auth| auth.header.as_str()),
            )
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
pub struct ResponsesCompat {

    pub web_search: bool,

    pub echo_web_search_call: bool,

    pub send_include: bool,

    pub effort_max: Option<String>,

    pub supports_user: bool,

    pub search_function_alias: Option<String>,

    pub echo_reasoning_content: bool,

    pub strip_prior_turn_reasoning: bool,

    pub strip_replayed_reasoning_content: bool,

    pub siwc_plan: bool,

    pub apply_patch_freeform: bool,
}

impl Default for ResponsesCompat {
    fn default() -> Self {
        Self {
            web_search: true,
            echo_web_search_call: true,
            send_include: true,
            effort_max: None,
            supports_user: true,
            search_function_alias: None,
            echo_reasoning_content: true,
            strip_prior_turn_reasoning: false,
            strip_replayed_reasoning_content: false,
            siwc_plan: false,
            apply_patch_freeform: false,
        }
    }
}

pub(crate) fn safe_provider_error_body(body: &str, api_key: &str) -> String {
    let redacted = if api_key.is_empty() {
        body.to_owned()
    } else {
        body.replace(api_key, "[REDACTED]")
    };
    redacted.chars().take(200).collect()
}

impl ProviderConfig {

    pub fn with_auth_header(
        mut self,
        header: &str,
        value_prefix: Option<String>,
    ) -> Result<Self, String> {
        let parsed = reqwest::header::HeaderName::from_bytes(header.as_bytes())
            .map_err(|_| format!("非法的凭据头名: {header:?}"))?;
        self.auth_header = Some(AuthHeader {
            header: parsed,
            value_prefix,
        });
        Ok(self)
    }

    pub fn auth_style(&self) -> crate::AuthStyle {
        match &self.auth_header {
            Some(over) => crate::AuthStyle::Custom {
                header: over.header.clone(),
                value_prefix: over.value_prefix.clone(),
            },
            None => crate::AuthStyle::Bearer,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn chat(
        base_url: &str,
        api_key: &str,
        model: &str,
        user_id_mode: Option<qaqh_config_schema::provider::UserSendMode>,
        chat_path: Option<String>,
        thinking_mode: ThinkingParamMode,
        cache_field: CacheTokenField,
        supports_thinking: bool,
        do_sample: Option<bool>,
    ) -> Self {
        Self {
            kind: ProviderKind::Chat,
            send_request_context: false,
            request_context: None,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            auth_header: None,
            chatgpt_account_headers: Vec::new(),
            deepseek_account_headers: Vec::new(),
            model: model.to_string(),
            user_id_mode,
            chat_path,
            responses_path: None,
            anthropic_path: None,
            gemini_path: None,
            thinking_mode,
            cache_field,
            cache_usage_semantics: qaqh_config_schema::provider::CacheUsageSemantics::default(),
            include_stream_usage: false,
            supports_thinking,
            thinking_budget_large: false,
            supports_reasoning_effort: true,
            effort_allowlist: None,
            tool_call_content_null: false,
            supports_reasoning_content: true,
            require_provider_parameters: false,
            qwen4_max_thinking_optimization: false,
            deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode::AppendTools,
            do_sample,
            responses_compat: ResponsesCompat::default(),
            prompt_cache_key: None,
            opencode_headers: None,
            custom_headers: Vec::new(),
            openrouter_routing: None,
            retry: None,
        }
    }

    pub fn responses(
        base_url: &str,
        api_key: &str,
        model: &str,
        responses_path: Option<String>,
    ) -> Self {
        Self {
            kind: ProviderKind::Responses,
            send_request_context: false,
            request_context: None,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            auth_header: None,
            chatgpt_account_headers: Vec::new(),
            deepseek_account_headers: Vec::new(),
            model: model.to_string(),
            user_id_mode: None,
            chat_path: None,
            responses_path,
            anthropic_path: None,
            gemini_path: None,
            thinking_mode: ThinkingParamMode::OpenAi,
            cache_field: CacheTokenField::default(),
            cache_usage_semantics: qaqh_config_schema::provider::CacheUsageSemantics::default(),
            include_stream_usage: false,
            supports_thinking: false,
            thinking_budget_large: false,
            supports_reasoning_effort: true,
            effort_allowlist: None,
            tool_call_content_null: false,
            supports_reasoning_content: false,
            require_provider_parameters: false,
            qwen4_max_thinking_optimization: false,
            deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode::AppendTools,
            do_sample: None,
            responses_compat: ResponsesCompat::default(),
            prompt_cache_key: None,
            opencode_headers: None,
            custom_headers: Vec::new(),
            openrouter_routing: None,
            retry: None,
        }
    }

    pub fn messages(
        base_url: &str,
        api_key: &str,
        model: &str,
        anthropic_path: Option<String>,
    ) -> Self {
        Self {
            kind: ProviderKind::Messages,
            send_request_context: false,
            request_context: None,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            auth_header: None,
            chatgpt_account_headers: Vec::new(),
            deepseek_account_headers: Vec::new(),
            model: model.to_string(),
            user_id_mode: None,
            chat_path: None,
            responses_path: None,
            anthropic_path,
            gemini_path: None,
            thinking_mode: ThinkingParamMode::OpenAi,
            cache_field: CacheTokenField::default(),
            cache_usage_semantics: qaqh_config_schema::provider::CacheUsageSemantics::default(),
            include_stream_usage: false,
            supports_thinking: true,
            thinking_budget_large: false,
            supports_reasoning_effort: true,
            effort_allowlist: None,
            tool_call_content_null: false,
            supports_reasoning_content: true,
            require_provider_parameters: false,
            qwen4_max_thinking_optimization: false,
            deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode::AppendTools,
            do_sample: None,
            responses_compat: ResponsesCompat::default(),
            prompt_cache_key: None,
            opencode_headers: None,
            custom_headers: Vec::new(),
            openrouter_routing: None,
            retry: None,
        }
    }

    pub fn gemini(base_url: &str, api_key: &str, model: &str, gemini_path: Option<String>) -> Self {
        Self {
            kind: ProviderKind::Gemini,
            send_request_context: false,
            request_context: None,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            auth_header: None,
            chatgpt_account_headers: Vec::new(),
            deepseek_account_headers: Vec::new(),
            model: model.to_string(),
            user_id_mode: None,
            chat_path: None,
            responses_path: None,
            anthropic_path: None,
            gemini_path,
            thinking_mode: ThinkingParamMode::OpenAi,
            cache_field: CacheTokenField::default(),
            cache_usage_semantics: qaqh_config_schema::provider::CacheUsageSemantics::default(),
            include_stream_usage: false,
            supports_thinking: true,
            thinking_budget_large: false,
            supports_reasoning_effort: true,
            effort_allowlist: None,
            tool_call_content_null: false,
            supports_reasoning_content: true,
            require_provider_parameters: false,
            qwen4_max_thinking_optimization: false,
            deferred_tools_mode: qaqh_config_schema::provider::DeferredToolsMode::AppendTools,
            do_sample: None,
            responses_compat: ResponsesCompat::default(),
            prompt_cache_key: None,
            opencode_headers: None,
            custom_headers: Vec::new(),
            openrouter_routing: None,
            retry: None,
        }
    }

    pub fn with_opencode_headers(mut self, session_id: &str, request_tag: &str) -> Self {
        if self.base_url.contains("opencode.ai/zen") {
            self.opencode_headers = Some(OpencodeHeaders::derive(session_id, request_tag));
        }
        self
    }

    pub fn with_retry(mut self, retry: Option<qaqh_config_schema::provider::RetrySpec>) -> Self {
        self.retry = retry;
        self
    }

    pub fn with_stream_usage(mut self, include: bool) -> Self {
        self.include_stream_usage = include;
        self
    }

    pub fn with_openrouter_compat(mut self) -> Self {
        self.supports_thinking = false;
        self.supports_reasoning_effort = false;
        self.tool_call_content_null = true;
        self.supports_reasoning_content = false;
        self.require_provider_parameters = true;
        self
    }

    pub fn with_custom_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.custom_headers = headers;
        self
    }

    pub fn with_openrouter_routing(
        mut self,
        routing: Option<qaqh_config_schema::provider::OpenRouterProviderRouting>,
    ) -> Self {
        self.openrouter_routing = routing.filter(|r| !r.is_empty());
        self
    }
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    ContentDelta(String),

    ReasoningDelta {
        kind: ReasoningKind,
        text: String,
    },
    ToolCallProgress {
        index: usize,
        id: String,
        name: String,

        args_chunk: String,
    },

    NativeToolProgress {
        index: usize,
        item_id: Option<String>,
        call_id: Option<String>,
        name: Option<String>,
        delta: String,
        input_so_far: String,
    },

    WebSearchStatus(String),
    Done {
        raw_message: Message,
        usage: Option<qaqh_config_schema::provider::ProviderUsage>,
        stop_reason: Option<String>,
    },

    UsageUpdate(qaqh_config_schema::provider::ProviderUsage),

    Error {
        kind: ErrorKind,
        message: String,
    },

    Retrying {
        attempt: u32,
        max_retries: u32,
        delay_secs: u64,
        error: String,
    },
}

#[cfg(test)]
mod opencode_headers_tests {
    use super::*;

    const B62: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

    #[test]
    fn derived_ids_follow_official_format_and_are_stable() {
        let h = OpencodeHeaders::derive("seed-abc", "turn-1");
        assert!(h.session_id.starts_with("ses_"));
        assert!(h.request_id.starts_with("msg_"));
        for tail in [
            h.session_id.trim_start_matches("ses_"),
            h.request_id.trim_start_matches("msg_"),
        ] {
            assert_eq!(tail.len(), 26);
            assert!(tail[..12].chars().all(|c| c.is_ascii_hexdigit()));
            assert!(tail[12..].chars().all(|c| B62.contains(c)));
        }

        let h2 = OpencodeHeaders::derive("seed-abc", "turn-1");
        assert_eq!(h.session_id, h2.session_id);
        assert_eq!(h.request_id, h2.request_id);

        let other_turn = OpencodeHeaders::derive("seed-abc", "turn-2");
        assert_eq!(h.session_id, other_turn.session_id);
        assert_ne!(h.request_id, other_turn.request_id);

        let other_session = OpencodeHeaders::derive("seed-xyz", "turn-1");
        assert_ne!(h.session_id, other_session.session_id);
    }

    #[test]
    fn with_opencode_headers_only_attaches_on_opencode_gateway() {
        let base = ProviderConfig::chat(
            "https://example.com/v1",
            "k",
            "m",
            None,
            None,
            ThinkingParamMode::OpenAi,
            CacheTokenField::None,
            false,
            None,
        );
        assert!(
            base.clone()
                .with_opencode_headers("seed", "turn")
                .opencode_headers
                .is_none()
        );
        let oc = ProviderConfig::chat(
            "https://opencode.ai/zen/go/v1",
            "k",
            "m",
            None,
            None,
            ThinkingParamMode::OpenAi,
            CacheTokenField::None,
            false,
            None,
        )
        .with_opencode_headers("seed", "turn");
        let hdrs = oc.opencode_headers.expect("headers must attach");
        assert!(hdrs.session_id.starts_with("ses_"));
        assert!(hdrs.request_id.starts_with("msg_"));
    }

    fn allowlist(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn clamp_snaps_to_nearest_allowed_ladder_level() {

        let al = allowlist(&["max", "high", "low"]);
        assert_eq!(clamp_effort_to_allowlist("low", &al), "low");
        assert_eq!(clamp_effort_to_allowlist("high", &al), "high");
        assert_eq!(clamp_effort_to_allowlist("max", &al), "max");

        assert_eq!(clamp_effort_to_allowlist("medium", &al), "high");

        assert_eq!(clamp_effort_to_allowlist("xhigh", &al), "max");

        assert_eq!(
            clamp_effort_to_allowlist("xhigh", &allowlist(&["high", "xhigh"])),
            "xhigh"
        );
    }

    #[test]
    fn clamp_unknown_request_falls_back_to_strongest_allowed() {
        let al = allowlist(&["low", "high"]);
        assert_eq!(clamp_effort_to_allowlist("ultra", &al), "high");
    }

    #[test]
    fn endpoint_domain_matchers_reject_lookalikes() {
        assert!(is_openrouter_endpoint("https://openrouter.ai/api/v1"));
        assert!(is_openrouter_endpoint("https://api.openrouter.ai/v1"));
        assert!(!is_openrouter_endpoint("https://evilopenrouter.ai/v1"));
        assert!(!is_openrouter_endpoint("https://openrouter.ai.evil.com/v1"));

        assert!(is_bigmodel_endpoint("https://open.bigmodel.cn/api/coding/paas/v4"));
        assert!(is_bigmodel_endpoint("https://open.bigmodel.cn/api/paas/v4"));
        assert!(!is_bigmodel_endpoint("https://example.com/api/paas/v4"));

        assert!(is_kimi_endpoint("https://api.moonshot.cn/anthropic"));
        assert!(is_kimi_endpoint("https://api.moonshot.cn/v1"));
        assert!(!is_kimi_endpoint("https://evilmoonshot.cn/anthropic"));
        assert!(!is_kimi_endpoint("https://moonshot.cn.evil.com/anthropic"));

        assert!(is_volcengine_endpoint(
            "https://ark.cn-beijing.volces.com/api/plan"
        ));
        assert!(!is_volcengine_endpoint("https://evilvolces.com/api/plan"));
        assert!(!is_volcengine_endpoint("https://volces.com.evil.com/api/plan"));

        assert!(is_native_exclusive_messages_endpoint(
            "https://api.moonshot.cn/anthropic"
        ));
        assert!(is_native_exclusive_messages_endpoint(
            "https://token-plan.maas.qianwenaiapi.com/apps/anthropic"
        ));
        assert!(is_native_exclusive_messages_endpoint(
            "https://maas.qianwenaiapi.com/apps/anthropic"
        ));
        assert!(is_native_exclusive_messages_endpoint("https://api.anthropic.com"));
        assert!(is_native_exclusive_messages_endpoint(
            "https://ark.cn-beijing.volces.com/api/plan"
        ));
        assert!(is_native_exclusive_messages_endpoint(
            "https://dashscope.aliyuncs.com/apps/anthropic"
        ));
        assert!(!is_native_exclusive_messages_endpoint("https://my-proxy.example.com/v1"));
        assert!(!is_native_exclusive_messages_endpoint("https://fakeanthropic.com/v1"));
    }

    #[test]
    fn clamp_allowlist_without_ladder_entries_returns_input() {
        assert_eq!(
            clamp_effort_to_allowlist("medium", &allowlist(&["turbo"])),
            "medium"
        );
    }
}
