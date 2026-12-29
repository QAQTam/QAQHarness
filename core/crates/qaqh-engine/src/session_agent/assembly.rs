#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use qaqh_session::owner::SessionOwner;
use qaqh_config_schema::provider::ThinkingParamMode;

use crate::provider_job::ProviderRequestSpec;
use crate::session_loop::SessionLoop;
use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

pub fn provider_spec(
    config: &qaqh_config::Config,
    tools: Vec<qaqh_tool_core::ToolDef>,
) -> Result<ProviderRequestSpec, String> {
    let deepseek_account = config.credential == qaqh_config_schema::provider::CredentialSource::DeepseekAccount;
    let base_url = if deepseek_account {
        qaqh_auth::dsaccount::protocol::INFERENCE_ORIGIN.to_string()
    } else {
        config.base_url.clone()
    };
    if base_url.is_empty() {
        return Err(format!(
            "provider {}: endpoint base_url is empty; set it in providers.toml",
            config.provider_id
        ));
    }
    if config.max_tokens == 0 {
        return Err(format!(
            "provider {}: model {} has max_tokens = 0; fix the model definition in providers.toml",
            config.provider_id, config.model
        ));
    }
    let api_key = if deepseek_account {
        ""
    } else {
        config.api_key.as_str()
    };
    let provider = match config.wire {
        qaqh_config_schema::provider::Wire::Chat => qaqh_llm::ProviderConfig::chat(
            &base_url,
            api_key,
            &config.model,
            None,
            None,
            ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        ),
        qaqh_config_schema::provider::Wire::Responses => {
            qaqh_llm::ProviderConfig::responses(&base_url, api_key, &config.model, None)
        }
        qaqh_config_schema::provider::Wire::Messages => {
            qaqh_llm::ProviderConfig::messages(&base_url, api_key, &config.model, None)
        }
        qaqh_config_schema::provider::Wire::Gemini => {
            qaqh_llm::ProviderConfig::gemini(&base_url, api_key, &config.model, None)
        }
    };
    let mut provider = apply_endpoint_compat(provider, &config.compat);
    let deferred_mode = qaqh_config_schema::provider::resolve_deferred_tools_mode(
        config.compat.deferred_tools,
        &config.model_capabilities.deferred_tools,
    );
    match (deferred_mode, config.wire) {
        (qaqh_config_schema::provider::DeferredToolsMode::AppendTools, _)
        | (
            qaqh_config_schema::provider::DeferredToolsMode::ResponsesToolSearch,
            qaqh_config_schema::provider::Wire::Responses,
        )
        | (
            qaqh_config_schema::provider::DeferredToolsMode::MessagesToolReference,
            qaqh_config_schema::provider::Wire::Messages,
        ) => {}
        (qaqh_config_schema::provider::DeferredToolsMode::SystemMessageTools, _) => {
            return Err(format!(
                "provider {}: deferred_tools mode system_message_tools is not implemented yet",
                config.provider_id
            ));
        }
        (mode, wire) => {
            return Err(format!(
                "provider {}: deferred_tools mode {mode:?} is incompatible with wire {}",
                config.provider_id,
                wire.as_str()
            ));
        }
    }
    provider.deferred_tools_mode = deferred_mode;
    if !config.provider_headers.is_empty() {
        provider.custom_headers = config
            .provider_headers
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
    }
    provider.openrouter_routing = config
        .openrouter_routing
        .clone()
        .filter(|routing| !routing.is_empty());
    if config.wire == qaqh_config_schema::provider::Wire::Responses {
        provider.responses_compat.web_search &= config.model_native_web_search;
    }
    if deepseek_account && config.wire == qaqh_config_schema::provider::Wire::Responses {
        apply_deepseek_responses_facts(&mut provider, &config.model);
    }
    if qaqh_llm::is_openrouter_endpoint(&base_url) && config.wire == qaqh_config_schema::provider::Wire::Responses {
        apply_openrouter_responses_facts(&mut provider, &config.model_reasoning_levels);
    }
    if qaqh_llm::is_bigmodel_endpoint(&base_url) && config.wire == qaqh_config_schema::provider::Wire::Chat {
        apply_bigmodel_chat_facts(&mut provider);
    }
    if qaqh_llm::is_bigmodel_endpoint(&base_url)
        && config.wire == qaqh_config_schema::provider::Wire::Responses
    {
        apply_bigmodel_responses_facts(&mut provider);
    }
    if config.wire == qaqh_config_schema::provider::Wire::Responses {
        provider.responses_compat.effort_max =
            qaqh_config_schema::profile::transmitted_responses_ceiling(
                &base_url,
                config.wire,
                config.credential,
                config.compat.responses_effort_max.as_deref(),
                &config.model_reasoning_levels,
            );
    }
    let mut spec = ProviderRequestSpec::new(provider, config.max_tokens)
        .with_credential(config.credential)
        .with_context(config.context_length, config.auto_compact_threshold)
        .with_soft_handoff_tokens(config.soft_handoff_tokens);
    if !tools.is_empty() {
        spec = spec.with_tools(tools);
    }

    crate::handoff::ensure_declared(&mut spec.tools);
    let effort = config.reasoning_effort.trim();
    if !effort.is_empty() {
        spec = spec.with_effort(effort.to_string());
    }
    Ok(spec)
}

fn apply_endpoint_compat(
    mut provider: qaqh_llm::ProviderConfig,
    compat: &qaqh_config_schema::provider::EndpointCompat,
) -> qaqh_llm::ProviderConfig {
    provider.responses_compat = qaqh_llm::ResponsesCompat {
        web_search: compat.responses_web_search,
        echo_web_search_call: compat.responses_echo_web_search_call,
        send_include: compat.responses_send_include,
        effort_max: compat.responses_effort_max.clone(),
        supports_user: compat.responses_supports_user,
        search_function_alias: compat.responses_search_function_alias.clone(),
        echo_reasoning_content: compat.responses_echo_reasoning_content,
        siwc_plan: compat.responses_siwc_plan,
        apply_patch_freeform: compat.apply_patch_input_format
            == qaqh_config_schema::provider::ApplyPatchInputFormat::CodexCustom,
        ..provider.responses_compat
    };
    provider.thinking_mode = compat.thinking_mode.clone();
    provider.cache_field = compat.cache_field.clone();
    provider.cache_usage_semantics = compat.cache_usage_semantics;
    provider.include_stream_usage = compat.include_stream_usage;
    provider.supports_thinking = compat.supports_thinking;
    provider.thinking_budget_large = compat.thinking_budget_large;
    provider.supports_reasoning_effort = compat.supports_reasoning_effort;
    provider.effort_allowlist = compat.effort_allowlist.clone();
    provider.supports_reasoning_content = compat.supports_reasoning_content;
    provider.require_provider_parameters = compat.require_provider_parameters;
    provider.qwen4_max_thinking_optimization = compat.qwen4_max_thinking_optimization;
    provider.do_sample = compat.do_sample;
    provider.user_id_mode = compat.user_id_mode.clone();
    provider.retry = compat.retry.clone();
    if provider.chat_path.is_none() {
        provider.chat_path = compat.path.clone();
    }
    if provider.responses_path.is_none() {
        provider.responses_path = compat.path.clone();
    }
    if provider.anthropic_path.is_none() {
        provider.anthropic_path = compat.path.clone();
    }
    if provider.gemini_path.is_none() {
        provider.gemini_path = compat.path.clone();
    }
    provider
}

fn apply_bigmodel_chat_facts(provider: &mut qaqh_llm::ProviderConfig) {
    provider.cache_field = qaqh_config_schema::provider::CacheTokenField::PromptDetailsCached;
    provider.cache_usage_semantics = qaqh_config_schema::provider::CacheUsageSemantics::Inclusive;
    provider.include_stream_usage = false;
    if provider.effort_allowlist.is_none() {
        provider.effort_allowlist = Some(vec![
            "none".into(),
            "minimal".into(),
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
            "max".into(),
        ]);
    }
}

fn apply_bigmodel_responses_facts(provider: &mut qaqh_llm::ProviderConfig) {
    let compat = &mut provider.responses_compat;
    // Live probe confirmed /api/v1/responses accepts effort=max and returns
    // plaintext reasoning content without encrypted_content.
    compat.effort_max = Some("max".into());
    compat.send_include = false;
    provider.cache_usage_semantics = qaqh_config_schema::provider::CacheUsageSemantics::Inclusive;
}

fn apply_deepseek_responses_facts(provider: &mut qaqh_llm::ProviderConfig, model: &str) {
    let compat = &mut provider.responses_compat;
    compat.effort_max = Some("max".into());
    compat.send_include = false;
    compat.web_search &= model.starts_with("deepseek-v4-pro");
    compat.strip_prior_turn_reasoning = true;
    compat.strip_replayed_reasoning_content = true;
}

fn apply_openrouter_responses_facts(
    provider: &mut qaqh_llm::ProviderConfig,
    reasoning_levels: &[String],
) {
    let compat = &mut provider.responses_compat;
    compat.send_include = false;
    compat.supports_user = false;
    if compat.effort_max.as_deref() == Some("high")
        && (reasoning_levels.is_empty()
            || reasoning_levels.iter().any(|level| {
                matches!(
                    qaqh_config_schema::profile::canonical_reasoning_effort(level),
                    Some("xhigh" | "max" | "ultra")
                )
            }))
    {
        compat.effort_max = Some(
            if reasoning_levels.iter().any(|level| {
                qaqh_config_schema::profile::canonical_reasoning_effort(level) == Some("ultra")
            }) {
                "ultra".into()
            } else {
                "max".into()
            },
        );
    }
}

pub fn tool_policy(
    workspace_root: impl Into<PathBuf>,
    permission_level: u8,
    sandbox: qaqh_tools::workspace::tool_api::SandboxMode,
    trusted_dirs: HashSet<PathBuf>,
    os_sandbox_enabled: bool,
    allow_network: bool,
) -> ToolPolicySnapshot {
    let workspace_root = workspace_root.into();
    let permission_level = qaqh_tools::workspace::PermissionLevel::from_u8(permission_level);
    // B7：持久化信任库里的历史条目同样必须过受保护过滤（旧版本可能持久化过自管理 /
    // skill 路径）；不合格的目录连 trusted_dirs 都不进入。
    let trusted_dirs: HashSet<PathBuf> = trusted_dirs
        .into_iter()
        .filter(|dir| {
            qaqh_tools::permission::trust_roots::approval_trust_root_allowed(dir, &workspace_root)
        })
        .collect();
    let sandbox_spec = qaqh_tools::workspace::tool_api::SandboxSpec::for_permission_with_network(
        workspace_root.clone(),
        permission_level,
        os_sandbox_enabled,
        allow_network,
    )
    .with_trusted_roots(trusted_dirs.iter().cloned());
    ToolPolicySnapshot {
        workspace_root,
        permission_level,
        sandbox,
        trusted_dirs,
        sandbox_spec,
    }
}

pub fn tool_defs(manager: &qaqh_tools::workspace::ToolManager) -> Vec<qaqh_tool_core::ToolDef> {
    manager.filtered_defs()
}

pub fn sandbox_for_policy(
    policy: Option<qaqh_protocol::InteractionPolicy>,
) -> qaqh_tools::workspace::tool_api::SandboxMode {
    match policy {
        None | Some(qaqh_protocol::InteractionPolicy::Interactive) => {
            qaqh_tools::workspace::tool_api::SandboxMode::Main
        }
        Some(qaqh_protocol::InteractionPolicy::AutonomousSandbox) => {
            qaqh_tools::workspace::tool_api::SandboxMode::AutonomousSandbox
        }
    }
}

pub fn workspace_root(cwd: Option<String>, fallback: &Path) -> PathBuf {
    cwd.map(PathBuf::from)
        .unwrap_or_else(|| fallback.to_path_buf())
}

pub struct SpawnInput<'a> {
    pub session_id: &'a str,

    pub owner: Arc<SessionOwner>,

    pub config: &'a qaqh_config::Config,

    pub tool_mode: String,

    pub allowed_tools: Vec<String>,

    pub global_allowed_tools: Option<Vec<String>>,
    pub permission_level: u8,
    pub sandbox: qaqh_tools::workspace::tool_api::SandboxMode,
    pub workspace_root: PathBuf,
    pub exec_sessions: Arc<crate::ExecSessionManager>,

    pub todo_host: Arc<dyn qaqh_tools::workspace::todo::TodoHost>,

    pub workspace_resolver: Option<crate::session_loop::WorkspaceResolver>,

    pub extra_v2_tools: Vec<qaqh_tool_core::v2::ErasedAsyncTool>,

    pub trusted_store: Option<std::sync::Arc<qaqh_tools::workspace::TrustedFolderStore>>,
}

impl<'a> SpawnInput<'a> {

    pub fn for_session(
        session_id: &'a str,
        config: &'a qaqh_config::Config,
        tool_mode: &str,
        custom_tools: &[String],
        workspace_root: PathBuf,
        owner: Arc<SessionOwner>,
        exec_sessions: Arc<crate::ExecSessionManager>,
        todo_host: Arc<dyn qaqh_tools::workspace::todo::TodoHost>,
    ) -> Result<Self, String> {
        Ok(Self {
            session_id,
            owner,
            config,
            tool_mode: tool_mode.to_string(),
            allowed_tools: session_tool_allowlist(tool_mode, custom_tools)?,
            global_allowed_tools: config
                .tool_allowlist_enabled
                .then(|| config.tool_allowlist.clone()),
            permission_level: config.permission_level,
            sandbox: qaqh_tools::workspace::tool_api::SandboxMode::Main,
            workspace_root,
            exec_sessions,
            todo_host,
            workspace_resolver: None,
            extra_v2_tools: Vec::new(),
            trusted_store: None,
        })
    }
}

pub fn session_tool_allowlist(
    tool_mode: &str,
    custom_tools: &[String],
) -> Result<Vec<String>, String> {
    if tool_mode.is_empty() || tool_mode == qaqh_tool_core::tool_mode::STANDARD {
        return Ok(Vec::new());
    }
    if tool_mode == qaqh_tool_core::tool_mode::PTC {
        #[cfg(feature = "ptc")]
        return Ok(Vec::new());
        #[cfg(not(feature = "ptc"))]
        return Err("PTC tool mode is not enabled in this build".into());
    }
    if let Some(tools) = crate::tool_registration::preset_tools_for_mode(tool_mode) {
        return Ok(tools);
    }
    if tool_mode == qaqh_tool_core::tool_mode::CUSTOM {
        if custom_tools.is_empty() {
            return Err("custom tool mode requires at least one tool in custom_tools".into());
        }
        return Ok(custom_tools.to_vec());
    }
    Err(format!("unknown session tool mode {tool_mode:?}"))
}

pub fn assemble(input: SpawnInput<'_>) -> Result<Arc<SessionLoop>, String> {
    let SpawnInput {
        session_id,
        owner,
        config,
        tool_mode,
        allowed_tools,
        global_allowed_tools,
        permission_level,
        sandbox,
        workspace_root,
        exec_sessions,
        todo_host,
        workspace_resolver,
        extra_v2_tools,
        trusted_store,
    } = input;

    let surface = crate::tool_registration::build_session_tool_surface(
        todo_host,
        extra_v2_tools,
    );
    let tool_manager = surface.manager;
    {
        let mut manager = tool_manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::tool_surface::apply_mode_allowlists_for_mode(
            &mut manager,
            &tool_mode,
            allowed_tools,
            global_allowed_tools,
        );
    }
    let persisted_trusted_dirs = trusted_store
        .as_ref()
        .map(|store| store.snapshot_for_workspace(&workspace_root))
        .unwrap_or_default();
    let policy = tool_policy(
        workspace_root.clone(),
        permission_level,
        sandbox,
        persisted_trusted_dirs,
        config.sandbox.enabled,
        config.sandbox.allow_network,
    );

    let (mut defs, ptc_instructions) = {
        let manager = tool_manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            tool_defs(&manager),
            crate::ptc_host::ptc_instructions(&tool_mode, &manager),
        )
    };
    crate::tool_surface::filter_defs_for_sandbox(&mut defs, policy.sandbox_spec.enabled);
    let mut provider = provider_spec(config, defs)?.with_ptc_instructions(ptc_instructions);

    if sandbox == qaqh_tools::workspace::tool_api::SandboxMode::Main {
        let (title, source) = owner.title_state();
        if crate::session_title::should_declare(title.as_deref(), source.as_deref()) {
            crate::session_title::ensure_declared(&mut provider.tools);
        }
    }

    let port = Arc::new(WorkspaceToolPort::new(
        session_id,
        Arc::clone(&tool_manager),
        policy,
        owner.lifecycle(),
        exec_sessions,
    ));
    port.set_trusted_store(trusted_store);

    port.install_native_registry(surface.registry);

    let loop_ = SessionLoop::new(
        session_id,
        Arc::clone(&owner),
        port,
        provider,
        workspace_root.clone(),
    );

    if let Some(hooks) = crate::session_hooks::SessionHooks::spawn(
        session_id,
        owner,
        config,
        &workspace_root,
        permission_level,
    ) {
        loop_.set_hooks(Arc::new(hooks));
    }

    if let Some(resolver) = workspace_resolver {
        loop_.set_workspace_resolver(resolver);
    }
    Ok(loop_)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_responses_facts_are_pinned_to_the_official_endpoint_contract() {

        let flash = qaqh_llm::ProviderConfig::responses(
            "https://api.deepseek.com",
            "",
            "deepseek-flash",
            None,
        );
        let mut flash = apply_endpoint_compat(flash, &qaqh_config_schema::provider::EndpointCompat::default());
        apply_deepseek_responses_facts(&mut flash, "deepseek-flash");
        assert_eq!(flash.responses_compat.effort_max.as_deref(), Some("max"));
        assert!(!flash.responses_compat.send_include);

        assert!(!flash.responses_compat.web_search);

        assert!(!flash.responses_compat.apply_patch_freeform);
        assert!(flash.responses_compat.strip_prior_turn_reasoning);
        assert!(flash.responses_compat.strip_replayed_reasoning_content);

        let pro = qaqh_llm::ProviderConfig::responses(
            "https://api.deepseek.com",
            "",
            "deepseek-v4-pro",
            None,
        );
        let mut pro = apply_endpoint_compat(pro, &qaqh_config_schema::provider::EndpointCompat::default());
        apply_deepseek_responses_facts(&mut pro, "deepseek-v4-pro");
        assert!(pro.responses_compat.web_search);
    }

    #[test]
    fn provider_spec_respects_model_native_web_search_switch() {
        let mut config = qaqh_config::Config::default();
        config.provider_id = "deepseek-oauth".into();
        config.wire = qaqh_config_schema::provider::Wire::Responses;
        config.credential = qaqh_config_schema::provider::CredentialSource::DeepseekAccount;
        config.max_tokens = 4096;
        config.model = "deepseek-v4-pro".into();

        config.model_native_web_search = false;
        let disabled = provider_spec(&config, Vec::new()).expect("spec");
        assert!(
            !disabled.provider.responses_compat.web_search,
            "关闭 native_web_search 时 deepseek-v4-pro 不得注入服务端 web_search"
        );

        config.model_native_web_search = true;
        let enabled = provider_spec(&config, Vec::new()).expect("spec");
        assert!(enabled.provider.responses_compat.web_search);

        config.model = "deepseek-flash".into();
        let flash = provider_spec(&config, Vec::new()).expect("spec");
        assert!(
            !flash.provider.responses_compat.web_search,
            "deepseek-flash 不支持服务端 web_search，即便开关开启也必须保持关闭"
        );
    }

    #[test]
    fn compat_projection_carries_the_endpoint_knobs() {
        let mut compat = qaqh_config_schema::provider::EndpointCompat::default();
        compat.responses_effort_max = Some("xhigh".into());
        compat.responses_send_include = false;
        compat.apply_patch_input_format = qaqh_config_schema::provider::ApplyPatchInputFormat::CodexCustom;
        compat.cache_usage_semantics = qaqh_config_schema::provider::CacheUsageSemantics::Inclusive;
        let provider = apply_endpoint_compat(
            qaqh_llm::ProviderConfig::responses("https://example.com", "k", "m", None),
            &compat,
        );
        assert_eq!(provider.responses_compat.effort_max.as_deref(), Some("xhigh"));
        assert!(!provider.responses_compat.send_include);
        assert!(provider.responses_compat.apply_patch_freeform);
        assert_eq!(
            provider.cache_usage_semantics,
            qaqh_config_schema::provider::CacheUsageSemantics::Inclusive
        );

        compat.cache_usage_semantics = qaqh_config_schema::provider::CacheUsageSemantics::Exclusive;
        let provider = apply_endpoint_compat(
            qaqh_llm::ProviderConfig::messages("https://example.com", "k", "m", None),
            &compat,
        );
        assert_eq!(
            provider.cache_usage_semantics,
            qaqh_config_schema::provider::CacheUsageSemantics::Exclusive
        );
    }

    #[test]
    fn provider_spec_dual_gates_deferred_tools_and_rejects_wire_mismatch() {
        use qaqh_config_schema::provider::{DeferredToolsMode, Wire};

        let mut config = qaqh_config::Config::default();
        config.provider_id = "test-ep".into();
        config.base_url = "https://example.com".into();
        config.wire = Wire::Responses;
        config.max_tokens = 4096;
        config.model = "deepseek-flash".into();

        // Relay (AppendTools) overrides capable model.
        config.compat.deferred_tools = DeferredToolsMode::AppendTools;
        config.model_capabilities.deferred_tools =
            [DeferredToolsMode::ResponsesToolSearch].into_iter().collect();
        let relay = provider_spec(&config, Vec::new()).expect("relay spec");
        assert_eq!(
            relay.provider.deferred_tools_mode,
            DeferredToolsMode::AppendTools
        );

        // Official endpoint with incapable model (e.g. deepseek-v4-pro) falls back to AppendTools.
        config.compat.deferred_tools = DeferredToolsMode::ResponsesToolSearch;
        config.model_capabilities.deferred_tools.clear();
        let incapable = provider_spec(&config, Vec::new()).expect("incapable spec");
        assert_eq!(
            incapable.provider.deferred_tools_mode,
            DeferredToolsMode::AppendTools
        );

        // Exact intersection enables native mode.
        config.model_capabilities.deferred_tools =
            [DeferredToolsMode::ResponsesToolSearch].into_iter().collect();
        let native = provider_spec(&config, Vec::new()).expect("native spec");
        assert_eq!(
            native.provider.deferred_tools_mode,
            DeferredToolsMode::ResponsesToolSearch
        );

        // Native mode mismatched with wire fails closed.
        config.wire = Wire::Chat;
        assert!(provider_spec(&config, Vec::new()).is_err());

        // Reserved Phase 3 mode fails closed even when both sides declare it.
        config.compat.deferred_tools = DeferredToolsMode::SystemMessageTools;
        config.model_capabilities.deferred_tools =
            [DeferredToolsMode::SystemMessageTools].into_iter().collect();
        assert!(provider_spec(&config, Vec::new()).is_err());
    }

    #[tokio::test]
    async fn for_session_takes_the_allowlist_only_when_it_is_enabled() {
        let mut config = qaqh_config::Config::default();
        config.permission_level = 2;
        config.tool_allowlist = vec!["read".into(), "exec_command".into()];

        config.tool_allowlist_enabled = true;
        let restricted = {
            let owner = test_owner();
            SpawnInput::for_session(
                "s",
                &config,
                "standard",
                &[],
                PathBuf::from("/w"),
                owner,
                Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
                Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            )
            .unwrap()
        };
        assert!(restricted.allowed_tools.is_empty());
        assert_eq!(
            restricted.global_allowed_tools,
            Some(vec!["read".into(), "exec_command".into()])
        );
        assert_eq!(restricted.permission_level, 2);

        config.tool_allowlist_enabled = false;
        let open = {
            let owner = test_owner();
            SpawnInput::for_session(
                "s",
                &config,
                "standard",
                &[],
                PathBuf::from("/w"),
                owner,
                Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
                Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            )
            .unwrap()
        };
        assert!(open.allowed_tools.is_empty());
        assert_eq!(open.global_allowed_tools, None);
    }

    #[test]
    fn session_tool_modes_resolve_to_their_runtime_tool_sets() {
        assert_eq!(
            session_tool_allowlist("minimal:b", &[]).unwrap(),
            crate::tool_registration::preset_tools_for_mode("minimal:b").unwrap()
        );
        assert_eq!(
            session_tool_allowlist("custom", &["exec_command".into()]).unwrap(),
            vec!["exec_command"]
        );
        assert!(session_tool_allowlist("custom", &[]).is_err());
    }

    #[test]
    fn provider_spec_forwards_provider_headers_and_openrouter_routing() {
        let mut config = qaqh_config::Config::default();
        config.provider_id = "openrouter".into();
        config.base_url = "https://openrouter.ai/api/v1".into();
        config.wire = qaqh_config_schema::provider::Wire::Responses;
        config.model = "tencent/hy4-flash".into();
        config.max_tokens = 4096;
        config
            .provider_headers
            .insert("X-Custom".into(), "val".into());
        config.openrouter_routing = Some(qaqh_config_schema::provider::OpenRouterProviderRouting {
            only: vec!["tencent/fp8".into()],
            allow_fallbacks: Some(false),
            ..Default::default()
        });
        config.compat.require_provider_parameters = true;
        config.compat.responses_effort_max = Some("high".into());
        config.model_reasoning_levels = vec!["high".into(), "max".into()];

        let spec = provider_spec(&config, vec![]).expect("provider spec");
        assert_eq!(
            spec.provider.custom_headers,
            vec![("X-Custom".to_string(), "val".to_string())]
        );
        assert_eq!(
            spec.provider
                .openrouter_routing
                .as_ref()
                .map(|r| r.only.as_slice()),
            Some(["tencent/fp8".to_string()].as_slice())
        );
        assert!(spec.provider.require_provider_parameters);
        assert_eq!(spec.provider.responses_compat.effort_max.as_deref(), Some("max"));
        assert!(!spec.provider.responses_compat.send_include);
        assert!(!spec.provider.responses_compat.supports_user);
    }

    #[test]
    fn bigmodel_coding_plan_chat_facts_are_pinned_to_endpoint_contract() {
        let mut config = qaqh_config::Config::default();
        config.provider_id = "glm-coding-plan".into();
        config.base_url = "https://open.bigmodel.cn/api/coding/paas/v4".into();
        config.wire = qaqh_config_schema::provider::Wire::Chat;
        config.model = "glm-5.3-flash".into();
        config.max_tokens = 4096;

        let spec = provider_spec(&config, vec![]).expect("bigmodel provider spec");
        assert_eq!(
            spec.provider.cache_field,
            qaqh_config_schema::provider::CacheTokenField::PromptDetailsCached
        );
        assert_eq!(
            spec.provider.cache_usage_semantics,
            qaqh_config_schema::provider::CacheUsageSemantics::Inclusive
        );
        assert!(!spec.provider.include_stream_usage);
        assert!(spec.provider.supports_thinking);
        assert!(spec.provider.supports_reasoning_content);
        assert!(spec.provider.supports_reasoning_effort);
        assert_eq!(
            spec.provider.effort_allowlist.as_deref(),
            Some(
                [
                    "none".to_string(),
                    "minimal".to_string(),
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string(),
                    "max".to_string(),
                ]
                .as_slice()
            )
        );
    }

    #[test]
    fn bigmodel_responses_facts_allow_max_effort_and_skip_encrypted_include() {
        let mut config = qaqh_config::Config::default();
        config.provider_id = "glm-coding-plan".into();
        config.base_url = "https://open.bigmodel.cn/api/v1".into();
        config.wire = qaqh_config_schema::provider::Wire::Responses;
        config.model = "glm-5.3-flash".into();
        config.max_tokens = 4096;

        let spec = provider_spec(&config, vec![]).expect("bigmodel responses provider spec");
        assert_eq!(spec.provider.kind, qaqh_llm::ProviderKind::Responses);
        assert_eq!(spec.provider.responses_compat.effort_max.as_deref(), Some("max"));
        assert!(!spec.provider.responses_compat.send_include);
        assert!(spec.provider.responses_compat.echo_reasoning_content);
        assert!(!spec.provider.responses_compat.strip_prior_turn_reasoning);
        assert_eq!(
            spec.provider.cache_usage_semantics,
            qaqh_config_schema::provider::CacheUsageSemantics::Inclusive
        );
    }

    #[test]
    fn messages_and_gemini_compat_project_path_and_thinking_budget_large() {
        let mut msg_cfg = qaqh_config::Config::default();
        msg_cfg.provider_id = "zcode".into();
        msg_cfg.base_url = "https://open.bigmodel.cn".into();
        msg_cfg.wire = qaqh_config_schema::provider::Wire::Messages;
        msg_cfg.model = "glm-5.3-flash".into();
        msg_cfg.max_tokens = 4096;
        msg_cfg.compat.path = Some("/api/anthropic/v1/messages".into());
        msg_cfg.compat.thinking_budget_large = true;

        let msg_spec = provider_spec(&msg_cfg, vec![]).expect("messages spec");
        assert_eq!(
            msg_spec.provider.anthropic_path.as_deref(),
            Some("/api/anthropic/v1/messages")
        );
        assert!(msg_spec.provider.thinking_budget_large);

        let mut gem_cfg = qaqh_config::Config::default();
        gem_cfg.provider_id = "gemini-custom".into();
        gem_cfg.base_url = "https://example.com".into();
        gem_cfg.wire = qaqh_config_schema::provider::Wire::Gemini;
        gem_cfg.model = "gemini-2.5-pro".into();
        gem_cfg.max_tokens = 4096;
        gem_cfg.compat.path = Some("/v1beta/models/{model}:generateContent".into());

        let gem_spec = provider_spec(&gem_cfg, vec![]).expect("gemini spec");
        assert_eq!(
            gem_spec.provider.gemini_path.as_deref(),
            Some("/v1beta/models/{model}:generateContent")
        );
    }

    fn test_owner() -> Arc<SessionOwner> {
        let dir = Box::leak(Box::new(tempfile::tempdir().expect("tempdir")));
        let db = Arc::new(qaqh_session::db::Db::open(dir.path().join("qaqh.db")).expect("open db"));
        Arc::new(SessionOwner::new(
            "s",
            db,
            Arc::new(std::sync::RwLock::new(None)),
        ))
    }
}
