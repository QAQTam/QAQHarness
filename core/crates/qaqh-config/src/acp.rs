
use std::collections::BTreeMap;

use crate::persistent::{
    ConfigStore, PersistentAcpAgentConfig, PersistentAcpConfig, PersistentConfig,
};

pub const PRESET_AGY_ID: &str = "agy";
pub const PRESET_AGY_DISPLAY_NAME: &str = "Antigravity CLI (ACP)";
pub const PRESET_AGY_COMMAND: &str = "agy";
pub const PRESET_AGY_ARGS: &[&str] = &["acp"];
pub const ACP_ORIGIN_PRESET: &str = "preset";
pub const ACP_ORIGIN_CUSTOM: &str = "custom";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAgentConfig {
    pub id: String,
    pub display_name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
    pub preset: bool,
}

impl AcpAgentConfig {
    pub fn preset_agy() -> Self {
        Self {
            id: PRESET_AGY_ID.to_string(),
            display_name: PRESET_AGY_DISPLAY_NAME.to_string(),
            command: PRESET_AGY_COMMAND.to_string(),
            args: PRESET_AGY_ARGS.iter().map(|arg| (*arg).to_string()).collect(),
            env: BTreeMap::new(),
            enabled: true,
            preset: true,
        }
    }

    pub fn from_persistent(id: &str, row: &PersistentAcpAgentConfig) -> Result<Self, String> {
        validate_agent_id(id)?;
        if row.display_name.trim().is_empty() {
            return Err(format!("ACP Agent `{id}` 缺少展示名称"));
        }
        validate_command(&row.command)?;
        validate_env(&row.env)?;
        Ok(Self {
            id: id.to_string(),
            display_name: row.display_name.trim().to_string(),
            command: row.command.trim().to_string(),
            args: row.args.clone(),
            env: row.env.clone(),
            enabled: row.enabled,
            preset: id == PRESET_AGY_ID,
        })
    }

    pub fn to_persistent(&self, origin: Option<String>) -> PersistentAcpAgentConfig {
        PersistentAcpAgentConfig {
            display_name: self.display_name.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            enabled: self.enabled,
            origin,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpConfig {
    pub extra_search_paths: Vec<String>,
    pub agents: BTreeMap<String, AcpAgentConfig>,
    pub preset_override: Option<AcpAgentConfig>,
}

pub fn validate_agent_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("ACP Agent id 不能为空".to_string());
    }
    if id.len() > 64 {
        return Err(format!("ACP Agent id 过长（{} 字节，上限 64）", id.len()));
    }
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return Err("ACP Agent id 不能为空".to_string());
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!(
            "ACP Agent id `{id}` 必须以小写字母或数字开头"
        ));
    }
    if let Some(bad) = chars.find(|ch| {
        !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || *ch == '-' || *ch == '_')
    }) {
        return Err(format!(
            "ACP Agent id `{id}` 含非法字符 `{bad}`（仅允许小写字母、数字、`-`、`_`）"
        ));
    }
    Ok(())
}

pub fn validate_command(command: &str) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("ACP Agent command 不能为空".to_string());
    }
    Ok(())
}

pub fn validate_env(env: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in env {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(format!("ACP Agent 非法环境变量名 `{key}`"));
        }
        if value.contains('\0') {
            return Err(format!("ACP Agent 环境变量 `{key}` 的值包含 NUL"));
        }
    }
    Ok(())
}

pub fn acp_config_from_persistent(raw: Option<&PersistentAcpConfig>) -> Result<AcpConfig, String> {
    let Some(raw) = raw else {
        return Ok(AcpConfig::default());
    };
    let mut out = AcpConfig {
        extra_search_paths: raw.extra_search_paths.clone().unwrap_or_default(),
        agents: BTreeMap::new(),
        preset_override: None,
    };
    for path in &out.extra_search_paths {
        if path.trim().is_empty() {
            return Err("ACP 搜索路径不能为空字符串".to_string());
        }
    }
    let Some(agents) = &raw.agents else {
        return Ok(out);
    };
    for (id, row) in agents {
        let config = AcpAgentConfig::from_persistent(id, row)?;
        if config.preset {
            out.preset_override = Some(config);
        } else {
            out.agents.insert(id.clone(), config);
        }
    }
    Ok(out)
}

pub fn persistent_from_acp(
    existing: Option<&PersistentAcpConfig>,
    config: &AcpConfig,
) -> PersistentAcpConfig {
    let mut agents = BTreeMap::new();
    if let Some(preset) = &config.preset_override {
        agents.insert(
            preset.id.clone(),
            preset.to_persistent(Some(ACP_ORIGIN_PRESET.to_string())),
        );
    }
    for (id, agent) in &config.agents {
        agents.insert(
            id.clone(),
            agent.to_persistent(Some(ACP_ORIGIN_CUSTOM.to_string())),
        );
    }
    PersistentAcpConfig {
        extra_search_paths: existing
            .and_then(|raw| raw.extra_search_paths.clone())
            .or_else(|| (!config.extra_search_paths.is_empty()).then(|| config.extra_search_paths.clone())),
        agents: (!agents.is_empty()).then_some(agents),
    }
}

pub fn load_acp_config(store: &ConfigStore) -> Result<AcpConfig, String> {
    let persistent = store.load()?.unwrap_or_default();
    acp_config_from_persistent(persistent.acp.as_ref())
}

pub fn upsert_acp_agent(
    store: &ConfigStore,
    agent: AcpAgentConfig,
    origin: Option<String>,
) -> Result<AcpConfig, String> {
    validate_agent_id(&agent.id)?;
    if agent.display_name.trim().is_empty() {
        return Err(format!("ACP Agent `{}` 缺少展示名称", agent.id));
    }
    validate_command(&agent.command)?;
    validate_env(&agent.env)?;
    if !agent.preset && agent.id == PRESET_AGY_ID {
        return Err("`agy` 是保留的内置预设 id".to_string());
    }
    let mut persistent = store.load()?.unwrap_or_default();
    let mut config = acp_config_from_persistent(persistent.acp.as_ref())?;
    let _origin = origin.unwrap_or_else(|| {
        if agent.preset {
            ACP_ORIGIN_PRESET
        } else {
            ACP_ORIGIN_CUSTOM
        }
        .to_string()
    });
    let mut stored = agent;
    stored.command = stored.command.trim().to_string();
    stored.display_name = stored.display_name.trim().to_string();
    if stored.preset || stored.id == PRESET_AGY_ID {
        stored.preset = true;
        stored.id = PRESET_AGY_ID.to_string();
        config.preset_override = Some(stored);
    } else {
        config.agents.insert(stored.id.clone(), stored);
    }
    persistent.acp = Some(persistent_from_acp(persistent.acp.as_ref(), &config));
    if !store.save(&persistent) {
        return Err("写入 config.toml 失败".to_string());
    }
    Ok(config)
}

pub fn delete_acp_agent(store: &ConfigStore, agent_id: &str) -> Result<AcpConfig, String> {
    validate_agent_id(agent_id)?;
    if agent_id == PRESET_AGY_ID {
        return Err("内置预设 `agy` 不可删除，请使用停用或恢复默认".to_string());
    }
    let mut persistent = store.load()?.unwrap_or_default();
    let mut config = acp_config_from_persistent(persistent.acp.as_ref())?;
    if config.agents.remove(agent_id).is_none() {
        return Err(format!("未找到 ACP Agent `{agent_id}`"));
    }
    persistent.acp = Some(persistent_from_acp(persistent.acp.as_ref(), &config));
    if persistent
        .acp
        .as_ref()
        .is_some_and(|acp| acp.agents.is_none() && acp.extra_search_paths.is_none())
    {
        persistent.acp = None;
    }
    if !store.save(&persistent) {
        return Err("写入 config.toml 失败".to_string());
    }
    Ok(config)
}

pub fn load_persistent(store: &ConfigStore) -> Result<PersistentConfig, String> {
    Ok(store.load()?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (tempfile::TempDir, ConfigStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ConfigStore::new(dir.path().join("config.toml"));
        (dir, store)
    }

    #[test]
    fn preset_agy_defaults_are_stable() {
        let preset = AcpAgentConfig::preset_agy();
        assert_eq!(preset.id, "agy");
        assert_eq!(preset.command, "agy");
        assert_eq!(preset.args, vec!["acp".to_string()]);
        assert!(preset.enabled);
        assert!(preset.preset);
    }

    #[test]
    fn rejects_invalid_id_and_empty_command() {
        for bad in ["", "Agy", "-agy", "ag y", "ag/y", "agy!", "中文"] {
            assert!(validate_agent_id(bad).is_err(), "expected {bad:?} rejected");
        }
        for good in ["agy", "my-agent", "agent_1", "a"] {
            assert!(validate_agent_id(good).is_ok(), "expected {good:?} accepted");
        }
        assert!(validate_command("  ").is_err());
        assert!(validate_command("agy").is_ok());
    }

    #[test]
    fn upsert_delete_roundtrip_and_preset_protection() {
        let (_dir, store) = temp_store();
        let mut custom = AcpAgentConfig {
            id: "my-acp".to_string(),
            display_name: "My ACP".to_string(),
            command: "/usr/bin/my-acp".to_string(),
            args: vec!["serve".to_string(), "--stdio".to_string()],
            env: BTreeMap::from([("API_KEY".to_string(), "x".to_string())]),
            enabled: true,
            preset: false,
        };
        let config = upsert_acp_agent(&store, custom.clone(), None).expect("upsert");
        assert!(config.agents.contains_key("my-acp"));
        let loaded = load_acp_config(&store).expect("load");
        assert_eq!(loaded.agents.get("my-acp"), Some(&custom));

        custom.enabled = false;
        let config = upsert_acp_agent(&store, custom.clone(), None).expect("update");
        assert!(!config.agents["my-acp"].enabled);

        assert!(delete_acp_agent(&store, "agy").is_err());
        let config = delete_acp_agent(&store, "my-acp").expect("delete");
        assert!(config.agents.is_empty());
        let loaded = load_acp_config(&store).expect("load empty");
        assert!(loaded.agents.is_empty());
    }

    #[test]
    fn invalid_persisted_row_fails_closed() {
        let (_dir, store) = temp_store();
        let mut persistent = PersistentConfig::default();
        persistent.acp = Some(PersistentAcpConfig {
            extra_search_paths: None,
            agents: Some(BTreeMap::from([(
                "BAD ID".to_string(),
                PersistentAcpAgentConfig {
                    display_name: "Bad".to_string(),
                    command: "bad".to_string(),
                    args: vec![],
                    env: BTreeMap::new(),
                    enabled: true,
                    origin: Some("custom".to_string()),
                },
            )])),
        });
        assert!(store.save(&persistent));
        assert!(load_acp_config(&store).is_err());
    }
}
