use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PersistentConfig {
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,

    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,

    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,

    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications_enabled: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_idle_unload_secs: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_allowlist_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_allowlist: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goals: Option<PersistentGoalsConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_tier: Option<u8>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<u8>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<PersistentExecConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_threshold: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<PersistentMcpConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<PersistentSandboxConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<crate::hooks::HookEventsConfig>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<PersistentAcpConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PersistentAcpConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_search_paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents:
        Option<std::collections::BTreeMap<String, PersistentAcpAgentConfig>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PersistentAcpAgentConfig {
    pub display_name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default = "default_enabled_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PersistentSandboxConfig {

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_network: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistentExecConfig {

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_shell: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_paths: Option<std::collections::BTreeMap<String, String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<std::collections::BTreeMap<String, String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_guard: Option<PersistentResourceGuardConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PersistentResourceGuardConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_high_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_max_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_swap_max_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_quota_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oom_score_adj: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PersistentGoalsConfig {

    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_token_budget: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistentMcpConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_external: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_shutdown_secs: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub inject_resource_env_block: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub servers: Option<HashMap<String, PersistentMcpServerConfig>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistentMcpServerConfig {

    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<HashMap<String, String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_concurrent_calls: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,

    #[serde(default = "default_enabled_true", skip_serializing_if = "is_true")]
    pub enabled: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

fn is_true(value: &bool) -> bool {
    *value
}

pub fn default_enabled_true() -> bool {
    true
}

impl Default for PersistentMcpServerConfig {
    fn default() -> Self {
        Self {
            command: None,
            args: None,
            env: None,
            url: None,
            headers: None,
            tools: None,
            resources: None,
            default_timeout_secs: None,
            max_concurrent_calls: None,
            cwd: None,
            enabled: true,
            origin: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_location() -> Self {
        Self::new(crate::platform::config_path())
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    pub fn load(&self) -> Result<Option<PersistentConfig>, String> {
        let Ok(mut data) = std::fs::read_to_string(&self.path) else {
            return Ok(None);
        };

        if let Ok(mut doc) = toml::from_str::<toml::Value>(&data) {
            let removed = doc.as_table_mut().is_some_and(|table| {
                let subagent = table.remove("subagent").is_some();
                let soft_handoff = table.remove("soft_handoff_tokens").is_some();
                subagent || soft_handoff
            });
            if removed {
                let stripped = toml::to_string_pretty(&doc)
                    .map_err(|error| format!("config.toml 迁移序列化失败: {error}"))?;
                if !self.write_content(&stripped) {
                    eprintln!("ConfigStore: 退役配置键迁移写回失败（内存按已剥离加载）");
                }
                data = stripped;
            }
        }
        toml::from_str(&data).map(Some).map_err(|error| {
            format!("config.toml 无法解析——配置格式已更新或文件损坏，请重新配置: {error}")
        })
    }

    pub fn save(&self, config: &PersistentConfig) -> bool {
        match toml::to_string_pretty(config) {
            Ok(content) => self.write_content(&content),
            Err(e) => {
                eprintln!("ConfigStore: serialization failed: {e}");
                false
            }
        }
    }

    pub fn write_content(&self, content: &str) -> bool {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        if let Err(e) = std::fs::create_dir_all(parent) {
            eprintln!(
                "ConfigStore: create_dir_all({}) failed: {e}",
                parent.display()
            );
            return false;
        }
        let mut temp = match tempfile::NamedTempFile::new_in(parent) {
            Ok(temp) => temp,
            Err(e) => {
                eprintln!("ConfigStore: write({}) failed: {e}", self.path.display());
                return false;
            }
        };
        let written = (|| -> std::io::Result<()> {
            std::io::Write::write_all(&mut temp, content.as_bytes())?;
            std::io::Write::flush(&mut temp)?;
            temp.as_file().sync_all()
        })();
        if let Err(e) = written {
            eprintln!(
                "ConfigStore: write({}) failed: {e}",
                temp.path().display()
            );
            return false;
        }
        if let Err(e) = temp.persist(self.path.clone()) {
            eprintln!(
                "ConfigStore: rename(temp -> {}) failed: {}",
                self.path.display(),
                e.error
            );
            return false;
        }
        true
    }
}
