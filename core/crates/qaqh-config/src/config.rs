use qaqh_config_schema::error::{ConfigError, ConfigResult};
use crate::secrets::SecretStore;
use qaqh_config_schema::persistent::{
    ConfigStore, PersistentConfig, PersistentExecConfig, PersistentGoalsConfig,
    PersistentMcpConfig, PersistentMcpServerConfig, PersistentSandboxConfig,
};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExecConfig {

    pub default_shell: Option<String>,

    pub shell_paths: std::collections::BTreeMap<String, String>,

    pub env: std::collections::BTreeMap<String, String>,

    pub resource_guard: qaqh_config_schema::resource_guard::ResourceGuardConfigDto,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoalsConfig {
    pub enabled: bool,
    pub max_token_budget: Option<u64>,
}

impl Default for GoalsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_token_budget: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SandboxConfig {
    pub enabled: bool,
    pub allow_network: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_network: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub provider_id: String,
    pub provider_name: String,
    pub profile_id: String,
    pub profile_name: String,
    pub profiles_catalog: qaqh_config_schema::profile::ProfilesDocument,
    pub default_model_selection: Option<qaqh_config_schema::profile::ModelSelection>,
    pub model_capabilities: qaqh_config_schema::provider::ModelCapabilities,
    pub model_reasoning_levels: Vec<String>,
    pub model_native_web_search: bool,
    pub openrouter_routing: Option<qaqh_config_schema::provider::OpenRouterProviderRouting>,
    pub provider_headers: std::collections::BTreeMap<String, String>,

    pub api_key: String,

    pub base_url: String,

    pub wire: qaqh_config_schema::provider::Wire,

    pub compat: qaqh_config_schema::provider::EndpointCompat,

    pub credential: qaqh_config_schema::provider::CredentialSource,

    pub model: String,

    pub max_tokens: u32,

    pub context_length: u32,

    pub reasoning_effort: String,

    pub lang: Option<String>,

    pub font_family: String,

    pub theme: Option<String>,

    pub notifications_enabled: Option<bool>,

    pub goals: GoalsConfig,

    pub exec: ExecConfig,

    pub permission_level: u8,

    pub auto_compact_threshold: f64,

    pub soft_handoff_tokens: u32,

    pub session_idle_unload_secs: u64,
    pub tool_allowlist_enabled: bool,
    pub tool_allowlist: Vec<String>,

    pub mcp: McpConfig,

    pub sandbox: SandboxConfig,

    pub hooks: qaqh_config_schema::hooks::HookEventsConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpTransportKind {
    #[default]
    Stdio,

    Http,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpServerOrigin {
    #[default]
    Local,

    External {
        source: String,
    },

    Plugin {
        marketplace: String,
        plugin: String,
    },
}

impl McpServerOrigin {
    pub fn tag(&self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::External { source } => format!("external:{source}"),
            Self::Plugin {
                marketplace,
                plugin,
            } => format!("plugin:{marketplace}:{plugin}"),
        }
    }

    pub fn parse(tag: &str) -> Result<Self, String> {
        let tag = tag.trim();
        if tag.is_empty() || tag == "local" {
            return Ok(Self::Local);
        }
        let mut parts = tag.split(':');
        let kind = parts.next().unwrap_or_default();
        let mut next_part = |slot: &str| -> Result<String, String> {
            let value = parts.next().unwrap_or_default().trim();
            if value.is_empty() {
                return Err(format!("[mcp] server origin {tag:?}: 缺少 {slot}"));
            }
            Ok(value.to_owned())
        };
        let origin = match kind {
            "external" => Self::External {
                source: next_part("source")?,
            },
            "plugin" => Self::Plugin {
                marketplace: next_part("marketplace")?,
                plugin: next_part("plugin")?,
            },
            other => {
                return Err(format!(
                    "[mcp] server origin 未知类别 {other:?}（允许 local / external:<source> / plugin:<marketplace>:<plugin>）"
                ));
            }
        };
        if parts.next().is_some() {
            return Err(format!("[mcp] server origin {tag:?}: 字段过多"));
        }
        Ok(origin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpServerConfig {
    pub transport: McpTransportKind,

    pub command: String,
    pub args: Vec<String>,

    pub env: std::collections::BTreeMap<String, String>,

    pub url: String,
    pub headers: std::collections::BTreeMap<String, String>,

    pub tools: Option<Vec<String>>,
    pub resources_enabled: bool,

    pub default_timeout_secs: u64,

    pub max_concurrent_calls: u32,

    pub cwd: String,

    #[serde(default = "qaqh_config_schema::persistent::default_enabled_true")]
    pub enabled: bool,

    #[serde(default)]
    pub origin: McpServerOrigin,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            transport: McpTransportKind::Stdio,
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: String::new(),
            headers: std::collections::BTreeMap::new(),
            tools: None,
            resources_enabled: true,
            default_timeout_secs: 60,
            max_concurrent_calls: 1,
            cwd: String::new(),
            enabled: true,
            origin: McpServerOrigin::Local,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpConfig {

    pub enabled: Option<bool>,

    pub idle_shutdown_secs: u64,

    pub servers: std::collections::BTreeMap<String, McpServerConfig>,

    #[serde(default = "default_import_external")]
    pub import_external: bool,

    #[serde(default)]
    pub inject_resource_env_block: bool,
}

impl McpConfig {

    pub fn effective_enabled(&self) -> bool {
        match self.enabled {
            Some(explicit) => explicit,
            None => self.any_server_enabled(),
        }
    }

    pub fn any_server_enabled(&self) -> bool {
        self.servers.values().any(|server| server.enabled)
    }
}

fn default_import_external() -> bool {
    true
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: None,
            idle_shutdown_secs: 300,
            servers: std::collections::BTreeMap::new(),
            import_external: default_import_external(),
            inject_resource_env_block: false,
        }
    }
}

pub(crate) fn map_mcp_config(
    mcp: Option<qaqh_config_schema::persistent::PersistentMcpConfig>,
) -> Result<McpConfig, String> {
    let Some(mcp) = mcp else {
        return Ok(McpConfig::default());
    };
    let mut servers = std::collections::BTreeMap::new();
    for (name, ps) in mcp.servers.unwrap_or_default() {
        validate_server_name(&name)?;
        let command = ps.command.unwrap_or_default();
        let url = ps.url.unwrap_or_default();
        let transport = match (command.trim().is_empty(), url.trim().is_empty()) {
            (false, true) => McpTransportKind::Stdio,
            (true, false) => {
                if !(url.starts_with("http://")
                    || url.starts_with("https://")

                    || url.starts_with("unix://"))
                {
                    return Err(format!(
                        "[mcp] server {name:?}: url 必须以 http:// 或 https:// 或 unix:// 开头"
                    ));
                }
                McpTransportKind::Http
            }
            (false, false) => {
                return Err(format!(
                    "[mcp] server {name:?}: command 与 url 互斥，只能配置其一"
                ));
            }
            (true, true) => {
                return Err(format!(
                    "[mcp] server {name:?}: 缺少 transport 配置——stdio 需要 command，http 需要 url"
                ));
            }
        };
        if let Some(tools) = &ps.tools
            && tools.iter().any(|t| t.trim().is_empty())
        {
            return Err(format!("[mcp] server {name:?}: tools 白名单包含空条目"));
        }
        let default_timeout_secs = match ps.default_timeout_secs {
            None => 60,
            Some(0) => {
                return Err(format!(
                    "[mcp] server {name:?}: default_timeout_secs 必须在 1..=3600（得到 0）"
                ));
            }
            Some(n) if n > 3600 => {
                return Err(format!(
                    "[mcp] server {name:?}: default_timeout_secs 必须在 1..=3600（得到 {n}）"
                ));
            }
            Some(n) => n,
        };
        let max_concurrent_calls = match ps.max_concurrent_calls {
            None => 1,
            Some(0) => {
                return Err(format!(
                    "[mcp] server {name:?}: max_concurrent_calls 必须在 1..=16（得到 0）"
                ));
            }
            Some(n) if n > 16 => {
                return Err(format!(
                    "[mcp] server {name:?}: max_concurrent_calls 必须在 1..=16（得到 {n}）"
                ));
            }
            Some(n) => n,
        };
        servers.insert(
            name,
            McpServerConfig {
                transport,
                command,
                args: ps.args.unwrap_or_default(),
                env: ps.env.unwrap_or_default().into_iter().collect(),
                url,
                headers: ps.headers.unwrap_or_default().into_iter().collect(),
                tools: ps
                    .tools
                    .map(|tools| tools.into_iter().map(|t| t.trim().to_owned()).collect()),
                resources_enabled: ps.resources.unwrap_or(true),
                default_timeout_secs,
                max_concurrent_calls,
                cwd: ps.cwd.unwrap_or_default().trim().to_owned(),
                enabled: ps.enabled,
                origin: match ps.origin.as_deref() {
                    None => McpServerOrigin::Local,
                    Some(tag) => McpServerOrigin::parse(tag)?,
                },
            },
        );
    }
    Ok(McpConfig {

        enabled: mcp.enabled,
        idle_shutdown_secs: mcp.idle_shutdown_secs.unwrap_or(300),
        servers,
        import_external: mcp.import_external.unwrap_or(true),
        inject_resource_env_block: mcp.inject_resource_env_block.unwrap_or(false),
    })
}

pub fn secret_placeholder_names(value: &str) -> Result<Vec<String>, String> {
    const PREFIX: &str = "${secret:";
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find(PREFIX) {

        let Some(after) = rest.get(start + PREFIX.len()..) else {
            return Err(format!("占位符位置非字符边界：{value:?}"));
        };
        let Some(end) = after.find('}') else {
            return Err(format!("占位符未闭合：{value:?} 中的 {PREFIX}…"));
        };
        let Some(name) = after.get(..end) else {
            return Err(format!("占位符名位置非字符边界：{value:?}"));
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        {
            return Err(format!(
                "占位符名非法（仅允许 [a-z0-9_-]）：{value:?} 中的 {PREFIX}{name}}}"
            ));
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
        let Some(tail) = after.get(end + 1..) else {
            return Err(format!("占位符尾部非字符边界：{value:?}"));
        };
        rest = tail;
    }
    Ok(names)
}

pub fn interpolate_secret_placeholders<F>(value: &str, resolve: F) -> Result<String, String>
where
    F: Fn(&str) -> Option<String>,
{
    let names = secret_placeholder_names(value)?;
    if names.is_empty() {
        return Ok(value.to_owned());
    }
    let mut resolved = std::collections::BTreeMap::new();
    for name in &names {
        let Some(value) = resolve(name) else {
            return Err(format!("secret {name:?} 不可用（未注册或解密失败）"));
        };
        resolved.insert(name.clone(), value);
    }
    let mut out = value.to_owned();
    for (name, secret) in &resolved {
        let placeholder = format!("${{secret:{name}}}");
        out = out.replace(&placeholder, secret);
    }
    Ok(out)
}

fn validate_mcp_secret_refs(mcp: &McpConfig, secrets: &SecretStore) -> Result<(), String> {
    for (name, server) in &mcp.servers {
        let available = || secrets.list_mcp();
        let check = |field: &str, value: &str| -> Result<(), String> {
            for secret_name in secret_placeholder_names(value)? {
                if !secrets.has_mcp(&secret_name) {
                    return Err(format!(
                        "[mcp] server {name:?} {field}: 引用的 secret {secret_name:?} 未注册；已注册：{:?}",
                        available()
                    ));
                }
            }
            Ok(())
        };
        for (key, value) in &server.env {
            check(&format!("env[{key}]"), value)?;
        }
        for (key, value) in &server.headers {
            check(&format!("headers[{key}]"), value)?;
        }
        for (index, arg) in server.args.iter().enumerate() {
            check(&format!("args[{index}]"), arg)?;
        }
    }
    Ok(())
}

fn validate_server_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("[mcp] server 名长度必须 1..=64（得到 {name:?}）"));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "[mcp] server 名 {name:?} 含非法字符：仅允许小写字母、数字、'_'、'-'"
        ));
    }
    Ok(())
}

pub const DEFAULT_CONTEXT_LENGTH: u32 = 383_000;

const FIRST_RUN_CONFIG: &str = r#"# QAQ-Harness 配置（首次启动自动生成）。
#
# 本文件只承载**全局策略**（权限档位、子代理、MCP、沙箱等）。
# 服务商与模型不再写在这里：端点、凭据与模型的唯一真源是同目录的
# providers.toml 目录（设置页「服务商与模型」维护），会话按
# model_selection 从目录解析端点与凭据。
#
# 服务商（providers.toml）字段一览：
#   [providers.<id>]        name / base_url / wire / credential / api_key
#   [providers.<id>.models.<model_id>]  context_window / max_output_tokens / reasoning_levels
#   default_model_selection = { provider, model }   # 新会话的缺省选择
#
# exec 子进程环境变量注入面（热重载：改完约 1.5s 自动生效，无需重启 daemon；
# 仅新 spawn 的子进程可见）：
#   [exec.env]
#   MY_TOOL_TOKEN = "${secret:my_tool_token}"   # 值引用 secrets.toml [secrets.mcp] 段
"#;

fn validate_exec_env_secret_refs(
    env: &std::collections::BTreeMap<String, String>,
    secrets: &SecretStore,
) -> Result<(), String> {
    for (key, value) in env {
        for secret_name in secret_placeholder_names(value)? {
            if !secrets.has_mcp(&secret_name) {
                return Err(format!(
                    "[exec] env[{key:?}]: 引用的 secret {secret_name:?} 未注册；已注册：{:?}",
                    secrets.list_mcp()
                ));
            }
        }
    }
    Ok(())
}

fn migrate_legacy_exec_tool_names(tools: &[String]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| match tool.as_str() {
            "exec" => "exec_command",
            "process" => "write_stdin",
            _ => tool.as_str(),
        })
        .map(String::from)
        .collect()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            provider_name: String::new(),
            profile_id: String::new(),
            profile_name: String::new(),
            profiles_catalog: Default::default(),
            default_model_selection: None,
            model_capabilities: Default::default(),
            model_reasoning_levels: Vec::new(),
            model_native_web_search: false,
            openrouter_routing: None,
            provider_headers: Default::default(),
            api_key: String::new(),
            base_url: String::new(),
            wire: qaqh_config_schema::provider::Wire::default(),
            compat: qaqh_config_schema::provider::EndpointCompat::default(),
            credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
            model: String::new(),
            max_tokens: 16384,
            context_length: DEFAULT_CONTEXT_LENGTH,
            reasoning_effort: String::new(),
            lang: None,
            font_family: String::new(),
            theme: None,
            notifications_enabled: None,
            goals: GoalsConfig::default(),
            exec: ExecConfig::default(),
            permission_level: 2,
            auto_compact_threshold: 0.75,
            soft_handoff_tokens: 0,
            session_idle_unload_secs: 300,
            tool_allowlist_enabled: false,
            tool_allowlist: Vec::new(),
            mcp: McpConfig::default(),
            sandbox: SandboxConfig::default(),
            hooks: qaqh_config_schema::hooks::HookEventsConfig::default(),
        }
    }
}

impl Config {

    fn config_io_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    pub fn load() -> ConfigResult<Self> {
        let _guard = Self::config_io_lock()
            .lock()
            .map_err(|_| ConfigError::LockPoisoned)?;
        Self::load_unlocked()
    }

    fn load_unlocked() -> ConfigResult<Self> {
        let store = ConfigStore::default_location();
        Self::load_from_paths_with(store, SecretStore::default_location())
    }

    pub fn update<F>(mutate: F) -> ConfigResult<Self>
    where
        F: FnOnce(&mut Self) -> Result<(), String>,
    {
        let _guard = Self::config_io_lock()
            .lock()
            .map_err(|_| ConfigError::LockPoisoned)?;
        let mut config = Self::load_unlocked()?;
        mutate(&mut config)?;
        config.save_unlocked()?;

        crate::watch::publish(std::sync::Arc::new(config.clone()));
        Ok(config)
    }

    pub fn load_from_paths_with(store: ConfigStore, secrets: SecretStore) -> ConfigResult<Self> {
        let mut cfg = Self::default();

        let mut pc = store.load().map_err(ConfigError::invalid)?;

        if pc.is_none() && !store.exists() {
            if store.write_content(FIRST_RUN_CONFIG) {
                log::info!(
                    "[config] 首次运行：已写入预设配置 {}",
                    store.path().display()
                );
                pc = store.load().map_err(ConfigError::invalid)?;
            }
        }

        let mut needs_rewrite = false;
        if let Some(pc) = pc {
            let provider_path = store.path().with_file_name("providers.toml");
            let provider_store = qaqh_config_schema::profile::ProfilesStore::load_or_create(&provider_path)
                .map_err(|error| ConfigError::invalid(format!("load providers.toml: {error}")))?;
            cfg.profiles_catalog = provider_store.document().clone();
            cfg.default_model_selection = cfg.profiles_catalog.default_model_selection.clone();
            if let Some(ref l) = pc.lang
                && !l.is_empty()
            {
                cfg.lang = Some(l.clone());
            }

            if let Some(ref f) = pc.font_family
                && !f.is_empty()
            {
                cfg.font_family = f.clone();
            }

            match pc.theme.as_deref() {
                Some(theme) if !theme.is_empty() => cfg.theme = Some(theme.to_string()),
                _ => cfg.theme = None,
            }

            if let Some(enabled) = pc.notifications_enabled {
                cfg.notifications_enabled = Some(enabled);
            }

            if let Some(ref g) = pc.goals {
                if let Some(enabled) = g.enabled {
                    cfg.goals.enabled = enabled;
                }
                if let Some(budget) = g.max_token_budget {
                    if budget == 0 {
                        return Err(ConfigError::Invalid(
                            "[goals] max_token_budget 必须 > 0（得到 0）".to_string(),
                        ));
                    }
                    cfg.goals.max_token_budget = Some(budget);
                }
            }

            if let Some(exec) = pc.exec {
                cfg.exec.default_shell = exec.default_shell.and_then(|shell| {
                    let shell = shell.trim().to_ascii_lowercase();
                    (!shell.is_empty() && shell != "auto").then_some(shell)
                });
                let mut shell_paths = std::collections::BTreeMap::new();
                for (dialect, path) in exec.shell_paths.unwrap_or_default() {
                    let key = dialect.trim().to_ascii_lowercase();
                    if !qaqh_config_schema::profile::dto::is_configurable_shell_dialect(&key) {
                        return Err(ConfigError::Invalid(format!(
                            "[exec.shell_paths] 仅支持 pwsh / bash / zsh / sh，收到 '{dialect}'"
                        )));
                    }
                    let trimmed = path.trim();
                    if !trimmed.is_empty() {
                        shell_paths.insert(key, trimmed.to_string());
                    }
                }
                cfg.exec.shell_paths = shell_paths;
                cfg.exec.env = exec.env.unwrap_or_default();
                cfg.exec.resource_guard =
                    qaqh_config_schema::resource_guard::from_persistent(exec.resource_guard.as_ref());
            }

            if let Some(tier) = pc.permission_tier {
                match qaqh_config_schema::policy::PermissionLevel::try_from_u8(tier) {
                    Ok(t) => cfg.permission_level = t.to_u8(),
                    Err(_) => {
                        log::warn!(
                            "[config] invalid permission_tier {tier} in config.toml (must be 1-3); \
falling back to 1 (read-only)"
                        );
                        cfg.permission_level = 1;
                    }
                }
            } else if let Some(pl) = pc.permission_level {
                match qaqh_config_schema::policy::PermissionLevel::from_legacy_u8(pl) {
                    Some(tier) => cfg.permission_level = tier.to_u8(),
                    None => {
                        log::warn!(
                            "[config] invalid permission_level {pl} in config.toml; \
falling back to 1 (read-only)"
                        );
                        cfg.permission_level = 1;
                    }
                }
            }

            if let Some(act) = pc.auto_compact_threshold {
                cfg.auto_compact_threshold = act;
            }
            if let Some(v) = pc.soft_handoff_tokens {
                cfg.soft_handoff_tokens = v;
            }

            if let Some(v) = pc.session_idle_unload_secs {
                cfg.session_idle_unload_secs = v;
            }
            cfg.tool_allowlist_enabled = pc.tool_allowlist_enabled.unwrap_or(false);
            let persisted_tool_allowlist = pc.tool_allowlist.clone().unwrap_or_default();
            cfg.tool_allowlist = migrate_legacy_exec_tool_names(&persisted_tool_allowlist);
            needs_rewrite |= cfg.tool_allowlist != persisted_tool_allowlist;

            if let Some(ref sb) = pc.sandbox {
                if let Some(enabled) = sb.enabled {
                    cfg.sandbox.enabled = enabled;
                }
                if let Some(allow_network) = sb.allow_network {
                    cfg.sandbox.allow_network = allow_network;
                }
            }

            if let Some(ref hooks) = pc.hooks {
                for key in hooks.unknown_events.keys() {
                    log::warn!("[config] unknown hook event name `{key}` in config.toml [hooks]");
                }
                cfg.hooks = hooks.clone();
            }

            cfg.mcp = map_mcp_config(pc.mcp.clone())?;

            validate_mcp_secret_refs(&cfg.mcp, &secrets)?;

            validate_exec_env_secret_refs(&cfg.exec.env, &secrets)?;

            if needs_rewrite && let Ok(Some(mut fresh)) = store.load() {
                if let Some(ref mut tools) = fresh.tool_allowlist {
                    *tools = migrate_legacy_exec_tool_names(tools);
                }
                let _ = store.save(&fresh);
            }
        }

        Ok(cfg)
    }

    pub fn save(&self) -> ConfigResult<()> {
        let _guard = Self::config_io_lock()
            .lock()
            .map_err(|_| ConfigError::LockPoisoned)?;
        self.save_unlocked()
    }

    fn save_unlocked(&self) -> ConfigResult<()> {
        self.save_with(
            &ConfigStore::default_location(),
            &SecretStore::default_location(),
        )
    }

    pub fn save_with(&self, store: &ConfigStore, _secrets: &SecretStore) -> ConfigResult<()> {

        let pc = PersistentConfig {
            lang: self.lang.clone(),
            font_family: if self.font_family.is_empty() {
                None
            } else {
                Some(self.font_family.clone())
            },
            theme: self.theme.clone(),
            notifications_enabled: self.notifications_enabled,
            goals: Some(PersistentGoalsConfig {
                enabled: Some(self.goals.enabled),
                max_token_budget: self.goals.max_token_budget,
            }),
            exec: Some(PersistentExecConfig {
                default_shell: self
                    .exec
                    .default_shell
                    .as_ref()
                    .filter(|shell| {
                        let shell = shell.trim();
                        !shell.is_empty() && !shell.eq_ignore_ascii_case("auto")
                    })
                    .cloned(),
                shell_paths: (!self.exec.shell_paths.is_empty())
                    .then(|| self.exec.shell_paths.clone()),
                env: (!self.exec.env.is_empty()).then(|| self.exec.env.clone()),
                resource_guard: self.exec.resource_guard.to_persistent(),
            }),
            permission_tier: Some(self.permission_level),

            permission_level: None,
            auto_compact_threshold: Some(self.auto_compact_threshold),
            soft_handoff_tokens: (self.soft_handoff_tokens > 0)
                .then_some(self.soft_handoff_tokens),
            session_idle_unload_secs: (self.session_idle_unload_secs > 0)
                .then_some(self.session_idle_unload_secs),
            tool_allowlist_enabled: Some(self.tool_allowlist_enabled),
            tool_allowlist: Some(self.tool_allowlist.clone()),
            mcp: Some(PersistentMcpConfig {

                enabled: self.mcp.enabled,
                import_external: Some(self.mcp.import_external),
                idle_shutdown_secs: Some(self.mcp.idle_shutdown_secs),
                inject_resource_env_block: Some(self.mcp.inject_resource_env_block),
                servers: (!self.mcp.servers.is_empty()).then(|| {
                    self.mcp
                        .servers
                        .iter()
                        .map(|(name, s)| {
                            (
                                name.clone(),
                                PersistentMcpServerConfig {
                                    command: (!s.command.is_empty()).then(|| s.command.clone()),
                                    args: (!s.args.is_empty()).then(|| s.args.clone()),
                                    env: (!s.env.is_empty())
                                        .then(|| s.env.clone().into_iter().collect()),
                                    url: (!s.url.is_empty()).then(|| s.url.clone()),
                                    headers: (!s.headers.is_empty())
                                        .then(|| s.headers.clone().into_iter().collect()),
                                    tools: s.tools.clone(),
                                    resources: Some(s.resources_enabled),
                                    default_timeout_secs: Some(s.default_timeout_secs),
                                    max_concurrent_calls: Some(s.max_concurrent_calls),
                                    cwd: (!s.cwd.trim().is_empty())
                                        .then(|| s.cwd.trim().to_owned()),
                                    enabled: s.enabled,
                                    origin: (s.origin != McpServerOrigin::Local)
                                        .then(|| s.origin.tag()),
                                },
                            )
                        })
                        .collect()
                }),
            }),
            sandbox: Some(PersistentSandboxConfig {
                enabled: Some(self.sandbox.enabled),
                allow_network: Some(self.sandbox.allow_network),
            }),
            hooks: (!self.hooks.is_empty()).then(|| self.hooks.clone()),
            acp: store
                .load()
                .ok()
                .flatten()
                .and_then(|existing| existing.acp),
        };
        log::info!(
            "[Config::save] writing to {}",
            qaqh_config_schema::platform::config_path().display()
        );
        if !store.save(&pc) {
            return Err(ConfigError::invalid(format!(
                "Failed to save config to {}",
                qaqh_config_schema::platform::config_path().display()
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod secret_tests {
    use super::*;
    use crate::secrets::SecretStore;
    use std::path::PathBuf;

    fn temp_dir() -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "qaqh-config-secret-test-{}-{n}",
            std::process::id()
        ))
    }

    #[test]
    fn legacy_model_config_is_rejected_with_reconfigure_hint() {
        let dir = temp_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let config_path = dir.join("config.toml");
        std::fs::write(
            &config_path,
            "provider_id = \"deepseek\"\napi_key = \"sk-legacy-secret\"\n",
        )
        .expect("write legacy config");

        let store = ConfigStore::new(config_path);
        let secrets = SecretStore::new(dir.join("secrets.toml"));
        let error = Config::load_from_paths_with(store, secrets).expect_err("旧格式配置必须被拒绝");
        assert!(
            error.to_string().contains("重新配置"),
            "报错必须提示重新配置: {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod c3_migration_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("qaqh-config-c3-{tag}-{}-{n}", std::process::id()))
    }

    fn setup(tag: &str, toml_text: &str) -> (PathBuf, ConfigStore, SecretStore) {
        let dir = temp_dir(tag);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("config.toml"), toml_text).expect("write toml");
        let store = ConfigStore::new(dir.join("config.toml"));
        let secrets = SecretStore::new(dir.join("secrets.toml"));
        (dir, store, secrets)
    }

    #[test]
    fn tool_allowlist_persists_empty_and_nonempty() {
        let (dir, store, secrets) = setup("tool-allowlist", "");
        let mut cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).unwrap();
        cfg.tool_allowlist_enabled = true;
        cfg.tool_allowlist = vec!["read".into()];
        cfg.save_with(&store, &secrets).unwrap();
        let mut cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).unwrap();
        assert!(cfg.tool_allowlist_enabled);
        assert_eq!(cfg.tool_allowlist, vec!["read"]);
        cfg.tool_allowlist.clear();
        cfg.save_with(&store, &secrets).unwrap();
        let cfg = Config::load_from_paths_with(store, secrets).unwrap();
        assert!(cfg.tool_allowlist_enabled);
        assert!(cfg.tool_allowlist.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exec_env_roundtrips_and_placeholders_stay_raw() {
        let (dir, store, secrets) = setup(
            "exec-env",
            "[exec.env]\nMY_TOKEN = \"${secret:my_key}\"\nPLAIN = \"plain-value\"\n",
        );

        secrets.set_mcp("my_key", "dummy").unwrap();
        let cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).unwrap();
        assert_eq!(
            cfg.exec.env.get("MY_TOKEN").map(String::as_str),
            Some("${secret:my_key}")
        );
        assert_eq!(
            cfg.exec.env.get("PLAIN").map(String::as_str),
            Some("plain-value")
        );

        cfg.save_with(&store, &secrets).unwrap();
        let reloaded = Config::load_from_paths_with(store, secrets).unwrap();
        assert_eq!(reloaded.exec.env, cfg.exec.env);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exec_env_unknown_secret_ref_fails_load() {
        let (dir, store, secrets) = setup(
            "exec-env-bad",
            "[exec.env]\nTOKEN = \"${secret:nope_key}\"\n",
        );
        let error = Config::load_from_paths_with(store, secrets).unwrap_err();
        assert!(error.to_string().contains("nope_key"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exec_default_shell_loads_normalizes_and_roundtrips() {
        let (dir, store, secrets) = setup("exec-shell", "[exec]\ndefault_shell = \"zsh\"\n");
        let cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).expect("load");
        assert_eq!(cfg.exec.default_shell.as_deref(), Some("zsh"));

        cfg.save_with(&store, &secrets).expect("save");
        let text = std::fs::read_to_string(dir.join("config.toml")).expect("read back");
        assert!(text.contains("[exec]"), "{text}");
        assert!(text.contains("default_shell = \"zsh\""), "{text}");

        let auto = Config {
            exec: ExecConfig {
                default_shell: Some("auto".into()),
                shell_paths: Default::default(),
                env: Default::default(),
                resource_guard: Default::default(),
            },
            ..Default::default()
        };
        auto.save_with(&store, &secrets).expect("save auto");
        let reloaded =
            Config::load_from_paths_with(store, secrets).expect("reload normalized config");
        assert_eq!(reloaded.exec.default_shell, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exec_shell_paths_load_reject_unknown_and_roundtrip() {
        let (dir, store, secrets) = setup(
            "exec-shell-paths",
            "[exec.shell_paths]\nPWSH = 'D:\\pwsh-rs.exe'\nbash = '  '\n",
        );
        let cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).expect("load");
        assert_eq!(
            cfg.exec.shell_paths.get("pwsh").map(String::as_str),
            Some(r"D:\pwsh-rs.exe")
        );
        assert!(!cfg.exec.shell_paths.contains_key("bash"));

        cfg.save_with(&store, &secrets).expect("save");
        let text = std::fs::read_to_string(dir.join("config.toml")).expect("read back");
        assert!(text.contains("[exec.shell_paths]"), "{text}");
        assert!(text.contains("pwsh ="), "{text}");
        let _ = std::fs::remove_dir_all(&dir);

        let (bad_dir, bad_store, bad_secrets) = setup(
            "exec-shell-paths-bad",
            "[exec.shell_paths]\ncmd = 'C:\\Windows\\System32\\cmd.exe'\n",
        );
        let err = Config::load_from_paths_with(bad_store, bad_secrets)
            .expect_err("unknown shell_paths key must fail closed");
        assert!(err.to_string().contains("cmd"), "{err}");
        let _ = std::fs::remove_dir_all(&bad_dir);
    }

    #[test]
    fn exec_resource_guard_loads_clamps_and_roundtrips() {
        let (dir, store, secrets) = setup(
            "exec-resource-guard",
            "[exec.resource_guard]\nenabled = false\nmemory_max_bytes = 2147483648\nmemory_swap_max_bytes = 0\ncpu_quota_percent = 200\noom_score_adj = 999\n",
        );
        let cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).expect("load");
        assert!(!cfg.exec.resource_guard.enabled);
        assert_eq!(cfg.exec.resource_guard.memory_max_bytes, Some(2_147_483_648));
        assert_eq!(cfg.exec.resource_guard.memory_swap_max_bytes, Some(0));
        assert_eq!(cfg.exec.resource_guard.cpu_quota_percent, Some(100));
        assert_eq!(cfg.exec.resource_guard.oom_score_adj, 700);

        cfg.save_with(&store, &secrets).expect("save");
        let text = std::fs::read_to_string(dir.join("config.toml")).expect("read back");
        assert!(text.contains("[exec.resource_guard]"), "{text}");

        let reloaded = Config::load_from_paths_with(store, secrets).expect("reload");
        assert_eq!(reloaded.exec.resource_guard, cfg.exec.resource_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_run_writes_unconfigured_model_once() {
        let dir = temp_dir("first-run");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let store = ConfigStore::new(dir.join("config.toml"));
        let secrets = SecretStore::new(dir.join("secrets.toml"));
        assert!(!store.exists(), "前置条件：还没有配置文件");

        let cfg = Config::load_from_paths_with(store.clone(), secrets.clone()).expect("load");
        assert!(cfg.model.is_empty());
        assert!(cfg.base_url.is_empty());
        assert!(cfg.default_model_selection.is_none());
        assert!(cfg.profiles_catalog.providers.is_empty());
        assert_eq!(cfg.wire, qaqh_config_schema::provider::Wire::Chat);
        assert_eq!(cfg.max_tokens, 16_384);
        assert_eq!(cfg.context_length, 383_000);
        assert!(cfg.reasoning_effort.is_empty());
        assert!(cfg.api_key.is_empty(), "预设不得带密钥");
        assert_eq!(
            cfg.compat,
            qaqh_config_schema::provider::EndpointCompat::default(),
            "compat 示例只存在于注释里，解析结果必须是 wire 缺省"
        );

        let text = std::fs::read_to_string(dir.join("config.toml")).expect("read preset");
        assert!(text.starts_with("# QAQ-Harness 配置"), "首启文件要自解释");
        assert!(
            text.contains("providers.toml"),
            "模板要指向 provider 目录真源"
        );
        assert!(!text.contains("\napi_key"), "写出的文件里不得有 api_key");

        Config::load_from_paths_with(store.clone(), secrets.clone()).expect("reload");
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml")).expect("read again"),
            text,
            "预设只写一次"
        );

        std::fs::write(dir.join("config.toml"), "this is not = valid toml").expect("write junk");
        let error = Config::load_from_paths_with(store, secrets)
            .expect_err("损坏的配置必须报错而不是静默回退");
        assert!(error.to_string().contains("重新配置"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml")).expect("read junk"),
            "this is not = valid toml",
            "损坏文件必须原样留在盘上等人修"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
