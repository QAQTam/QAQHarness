
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigDto {
    pub auto_compact_threshold: f64,
    pub soft_handoff_tokens: u32,
    pub permission_level: u8,
    pub lang: Option<String>,
    pub font_family: String,

    pub theme: Option<String>,

    pub notifications_enabled: bool,

    pub goals: GoalsDto,

    pub mcp: McpDto,

    pub exec: ExecDto,

    pub sandbox: SandboxDto,

    pub session_idle_unload_secs: u64,

    pub tool_allowlist_enabled: bool,

    pub tool_allowlist: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalsDto {

    pub enabled: bool,

    pub max_token_budget: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecDto {

    pub default_shell: Option<String>,

    #[serde(default)]
    pub shell_paths: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxDto {

    pub enabled: bool,

    #[serde(default)]
    pub allow_network: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDto {
    pub enabled: bool,
    pub idle_shutdown_secs: u64,
    pub explicit_enabled: Option<bool>,
    pub import_external: bool,

    pub servers: Vec<McpServerDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerDto {
    pub name: String,

    pub transport: String,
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

    pub enabled: bool,
    pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigPatch {
    #[serde(skip_serializing_if = "Option::is_none")]

    pub auto_compact_threshold: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub soft_handoff_tokens: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub exec: Option<ExecPatch>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPatch>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_idle_unload_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_allowlist_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_allowlist: Option<Vec<String>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub goals: Option<GoalsPatch>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpPatch>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_mode: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_external: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_shutdown_secs: Option<u64>,
}

pub const MAX_MCP_IDLE_SHUTDOWN_SECS: u64 = 86_400;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SandboxPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_network: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GoalsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_token_budget: Option<Option<u64>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExecPatch {

    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_shell: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_paths: Option<std::collections::BTreeMap<String, Option<String>>>,
}

pub const CONFIGURABLE_SHELL_DIALECTS: &[&str] = &["pwsh", "bash", "zsh", "sh"];

pub fn is_configurable_shell_dialect(name: &str) -> bool {
    CONFIGURABLE_SHELL_DIALECTS.contains(&name)
}

pub const SELECTABLE_DEFAULT_SHELLS: &[&str] = &[
    "auto",
    "pwsh",
    "bash",
    "bash4windows",
    "zsh",
    "sh",
    "powershell",
    "cmd",
];

pub fn is_valid_default_shell(name: &str) -> bool {
    name.is_empty() || SELECTABLE_DEFAULT_SHELLS.contains(&name)
}

impl ConfigPatch {

    pub fn validate(&self) -> Result<(), String> {

        if let Some(t) = self.auto_compact_threshold
            && (t.is_nan() || !(0.0..=1.0).contains(&t))
        {
            return Err(format!(
                "autoCompactThreshold 必须在 [0, 1] 区间（0=关闭），收到 {t}"
            ));
        }
        if let Some(level) = self.permission_level
            && !(1..=3).contains(&level)
        {
            return Err(format!(
                "permissionLevel 仅允许 1..=3（1=read-only, 2=workspace-write, 3=skip-permissions），收到 {level}"
            ));
        }
        if let Some(goals) = &self.goals
            && let Some(Some(v)) = goals.max_token_budget
            && v == 0
        {
            return Err("goals.maxTokenBudget 必须大于 0（null = 清除上限）".to_string());
        }
        if let Some(exec) = &self.exec {
            if let Some(default_shell) = &exec.default_shell {
                let key = default_shell.trim().to_ascii_lowercase();
                if !is_valid_default_shell(&key) {
                    return Err(format!(
                        "exec.defaultShell 仅支持 auto / pwsh / bash / zsh / sh / powershell / cmd，收到 '{default_shell}'"
                    ));
                }
            }
            if let Some(paths) = &exec.shell_paths {
                for (dialect, value) in paths {
                    let key = dialect.trim().to_ascii_lowercase();
                    if !is_configurable_shell_dialect(&key) {
                        return Err(format!(
                            "exec.shellPaths 仅支持 pwsh / bash / zsh / sh，收到 '{dialect}'"
                        ));
                    }
                    if let Some(path) = value
                        && path.contains('\0')
                    {
                        return Err(format!("exec.shellPaths.{key} 不得包含 NUL 字符"));
                    }
                }
            }
        }
        if let Some(mcp) = &self.mcp {
            if mcp.auto_mode == Some(false) {
                return Err(
                    "mcp.autoMode 只接受 true（回到跟随 servers 的自动模式）；关闭请改用 mcp.enabled=false"
                        .to_string(),
                );
            }
            if mcp.auto_mode == Some(true) && mcp.enabled.is_some() {
                return Err(
                    "mcp.autoMode=true 与 mcp.enabled 互斥（自动模式不接受显式开关）".to_string(),
                );
            }
            if let Some(secs) = mcp.idle_shutdown_secs
                && secs > MAX_MCP_IDLE_SHUTDOWN_SECS
            {
                return Err(format!(
                    "mcp.idleShutdownSecs 必须在 0..={MAX_MCP_IDLE_SHUTDOWN_SECS}（0=永不回收），收到 {secs}"
                ));
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dto_serializes_camel_case() {
        let dto = ConfigDto {
            auto_compact_threshold: 0.95,
            notifications_enabled: true,
            ..Default::default()
        };
        let s = serde_json::to_string(&dto).expect("serialize");
        assert!(s.contains("\"autoCompactThreshold\""), "{s}");
        assert!(s.contains("\"notificationsEnabled\""), "{s}");
    }

    #[test]
    fn dto_rejects_a_partial_payload() {
        let err = serde_json::from_value::<ConfigDto>(json!({ "lang": "zh" }))
            .expect_err("缺字段必须失败");
        assert!(err.to_string().contains("missing field"), "{err}");
    }

    #[test]
    fn dto_parses_the_full_wire_shape() {
        let payload = json!({
            "autoCompactThreshold": 0.95,
            "softHandoffTokens": 350000,
            "permissionLevel": 4,
            "lang": null,
            "fontFamily": "",
            "theme": null,
            "notificationsEnabled": true,
            "goals": { "enabled": true, "maxTokenBudget": null },
            "mcp": {
                "enabled": false,
                "idleShutdownSecs": 300,
                "explicitEnabled": null,
                "importExternal": true,
                "servers": []
            },
            "exec": { "defaultShell": "bash" },
            "sandbox": { "enabled": true },
            "sessionIdleUnloadSecs": 900,
            "toolAllowlistEnabled": false,
            "toolAllowlist": []
        });
        let dto: ConfigDto = serde_json::from_value(payload).expect("完整 wire 形状必须可解析");
        assert_eq!(dto.permission_level, 4);
        assert!((dto.auto_compact_threshold - 0.95).abs() < f64::EPSILON);
        assert_eq!(dto.soft_handoff_tokens, 350_000);
        assert!(dto.goals.enabled);
        assert_eq!(dto.goals.max_token_budget, None);
        assert_eq!(dto.exec.default_shell.as_deref(), Some("bash"));
        assert!(dto.exec.shell_paths.is_empty());
        assert!(dto.sandbox.enabled);
        assert_eq!(dto.session_idle_unload_secs, 900);
        assert!(!dto.mcp.enabled);
    }

    #[test]
    fn empty_patch_serializes_to_empty_object() {
        let s = serde_json::to_string(&ConfigPatch::default()).expect("serialize");
        assert_eq!(s, "{}");
    }

    #[test]
    fn patch_roundtrip_with_nested_goals() {
        let patch = ConfigPatch {
            auto_compact_threshold: Some(0.95),
            soft_handoff_tokens: Some(400_000),
            goals: Some(GoalsPatch {
                enabled: Some(true),
                max_token_budget: Some(Some(4096)),
            }),
            ..Default::default()
        };
        let v = serde_json::to_value(&patch).expect("serialize");
        assert_eq!(v["autoCompactThreshold"], json!(0.95));
        assert_eq!(v["softHandoffTokens"], json!(400_000));
        assert_eq!(v["goals"]["enabled"], json!(true));
        assert_eq!(v["goals"]["maxTokenBudget"], json!(4096));

        assert!(v.get("model").is_none());
        assert!(v.get("theme").is_none());
        let back: ConfigPatch = serde_json::from_value(v).expect("deserialize");
        assert_eq!(back, patch);

        let legacy: ConfigPatch = serde_json::from_value(json!({
            "max_tokens": 96_000,
            "goals": { "max_token_budget": 60 }
        }))
        .expect("未知键不报错");
        assert_eq!(
            legacy.auto_compact_threshold, None,
            "snake_case 键已不再生效"
        );

        assert_eq!(legacy.goals, Some(GoalsPatch::default()));
    }

    #[test]
    fn patch_validate_rejects_out_of_range() {
        let bad = ConfigPatch {
            auto_compact_threshold: Some(1.5),
            ..Default::default()
        };
        assert!(bad.validate().is_err());

        let disabled = ConfigPatch {
            auto_compact_threshold: Some(0.0),
            ..Default::default()
        };
        assert!(disabled.validate().is_ok());

        let bad_level = ConfigPatch {
            permission_level: Some(5),
            ..Default::default()
        };
        assert!(bad_level.validate().is_err(), "档位 5 必须被拒");
        let zero_level = ConfigPatch {
            permission_level: Some(0),
            ..Default::default()
        };
        assert!(zero_level.validate().is_err(), "档位 0 必须被拒");
        for level in 1..=3u64 {
            let ok_level = ConfigPatch {
                permission_level: Some(level),
                ..Default::default()
            };
            assert!(ok_level.validate().is_ok(), "档位 {level} 应合法");
        }
        let good = ConfigPatch {
            auto_compact_threshold: Some(0.95),
            ..Default::default()
        };
        assert!(good.validate().is_ok());
        assert!(!good.is_empty());
        assert!(ConfigPatch::default().is_empty());
    }

    #[test]
    fn shell_paths_patch_validates_dialects_and_roundtrips() {
        let mut paths = std::collections::BTreeMap::new();
        paths.insert("pwsh".to_string(), Some(r"D:\tools\pwsh-rs.exe".to_string()));
        paths.insert("bash".to_string(), None);
        let patch = ConfigPatch {
            exec: Some(ExecPatch {
                default_shell: None,
                shell_paths: Some(paths),
            }),
            ..Default::default()
        };
        patch.validate().expect("valid shell_paths patch");
        let v = serde_json::to_value(&patch).expect("serialize");
        assert_eq!(v["exec"]["shellPaths"]["pwsh"], json!(r"D:\tools\pwsh-rs.exe"));
        assert!(v["exec"]["shellPaths"]["bash"].is_null());
        let back: ConfigPatch = serde_json::from_value(v).expect("deserialize");
        assert_eq!(back, patch);

        let mut bad = std::collections::BTreeMap::new();
        bad.insert("cmd".to_string(), Some(r"C:\Windows\System32\cmd.exe".to_string()));
        let bad_patch = ConfigPatch {
            exec: Some(ExecPatch {
                default_shell: None,
                shell_paths: Some(bad),
            }),
            ..Default::default()
        };
        assert!(bad_patch.validate().is_err(), "cmd must be rejected");
    }

    #[test]
    fn default_shell_patch_validates_known_values() {
        for ok in ["", "auto", "AUTO", "pwsh", "Bash", "bash4windows", "zsh", "sh", "powershell", "cmd"] {
            let patch = ConfigPatch {
                exec: Some(ExecPatch {
                    default_shell: Some(ok.to_string()),
                    shell_paths: None,
                }),
                ..Default::default()
            };
            assert!(patch.validate().is_ok(), "expected valid default_shell: {ok:?}");
        }
        for bad in ["pwshh", "not-a-shell", "node", "python"] {
            let patch = ConfigPatch {
                exec: Some(ExecPatch {
                    default_shell: Some(bad.to_string()),
                    shell_paths: None,
                }),
                ..Default::default()
            };
            assert!(patch.validate().is_err(), "expected invalid default_shell: {bad:?}");
        }
    }
}
