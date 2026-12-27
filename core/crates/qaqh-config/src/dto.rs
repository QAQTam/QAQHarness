
use crate::config::Config;
use qaqh_config_schema::profile::{
    ConfigDto, ConfigPatch, ExecDto, GoalsDto, McpDto, McpServerDto, SandboxDto,
};

pub fn to_dto(cfg: &Config) -> ConfigDto {
    ConfigDto {
        auto_compact_threshold: cfg.auto_compact_threshold,
        soft_handoff_tokens: cfg.soft_handoff_tokens,
        permission_level: cfg.permission_level,
        lang: cfg.lang.clone(),
        font_family: cfg.font_family.clone(),
        theme: cfg.theme.clone(),
        notifications_enabled: cfg.notifications_enabled.unwrap_or(true),
        goals: GoalsDto {
            enabled: cfg.goals.enabled,
            max_token_budget: cfg.goals.max_token_budget,
        },
        mcp: McpDto {

            enabled: cfg.mcp.effective_enabled(),
            idle_shutdown_secs: cfg.mcp.idle_shutdown_secs,
            explicit_enabled: cfg.mcp.enabled,
            import_external: cfg.mcp.import_external,
            servers: cfg
                .mcp
                .servers
                .iter()
                .map(|(name, s)| McpServerDto {
                    name: name.clone(),
                    transport: match s.transport {
                        crate::config::McpTransportKind::Stdio => "stdio".into(),
                        crate::config::McpTransportKind::Http => "http".into(),
                    },
                    command: s.command.clone(),
                    args: s.args.clone(),
                    env: s.env.clone(),
                    url: s.url.clone(),
                    headers: s.headers.clone(),
                    tools: s.tools.clone(),
                    resources_enabled: s.resources_enabled,
                    default_timeout_secs: s.default_timeout_secs,
                    max_concurrent_calls: s.max_concurrent_calls,
                    cwd: s.cwd.clone(),
                    enabled: s.enabled,
                    origin: s.origin.tag(),
                })
                .collect(),
        },
        exec: ExecDto {
            default_shell: cfg.exec.default_shell.clone(),
            shell_paths: cfg.exec.shell_paths.clone(),
        },
        sandbox: SandboxDto {
            enabled: cfg.sandbox.enabled,
            allow_network: cfg.sandbox.allow_network,
        },
        session_idle_unload_secs: cfg.session_idle_unload_secs,
        tool_allowlist_enabled: cfg.tool_allowlist_enabled,
        tool_allowlist: cfg.tool_allowlist.clone(),
    }
}

pub fn apply_patch(cfg: &mut Config, patch: &ConfigPatch) -> Result<(), String> {
    patch.validate()?;
    if let Some(v) = patch.auto_compact_threshold {
        cfg.auto_compact_threshold = v;
    }
    if let Some(v) = patch.soft_handoff_tokens {
        cfg.soft_handoff_tokens = v;
    }
    if let Some(v) = patch.permission_level {

        cfg.permission_level = u8::try_from(v).unwrap_or(1);
    }
    if let Some(exec) = &patch.exec {
        if let Some(v) = &exec.default_shell {
            let shell = v.trim().to_ascii_lowercase();
            cfg.exec.default_shell = (!shell.is_empty() && shell != "auto").then_some(shell);
        }
        if let Some(paths) = &exec.shell_paths {
            for (dialect, value) in paths {
                let key = dialect.trim().to_ascii_lowercase();
                match value.as_deref().map(str::trim) {
                    Some(path) if !path.is_empty() => {
                        cfg.exec.shell_paths.insert(key, path.to_string());
                    }
                    _ => {
                        cfg.exec.shell_paths.remove(&key);
                    }
                }
            }
        }
    }
    if let Some(v) = patch.session_idle_unload_secs {
        cfg.session_idle_unload_secs = v;
    }
    if let Some(v) = patch.tool_allowlist_enabled {
        cfg.tool_allowlist_enabled = v;
    }
    if let Some(v) = &patch.tool_allowlist {
        cfg.tool_allowlist = v.clone();
    }
    if let Some(sandbox) = &patch.sandbox {
        if let Some(enabled) = sandbox.enabled {
            cfg.sandbox.enabled = enabled;
        }
        if let Some(allow_network) = sandbox.allow_network {
            cfg.sandbox.allow_network = allow_network;
        }
    }
    if let Some(goals) = &patch.goals {
        if let Some(enabled) = goals.enabled {
            cfg.goals.enabled = enabled;
        }
        if let Some(budget) = goals.max_token_budget {

            cfg.goals.max_token_budget = budget;
        }
    }
    if let Some(mcp) = &patch.mcp {
        if mcp.auto_mode == Some(true) {
            cfg.mcp.enabled = None;
        }
        if let Some(enabled) = mcp.enabled {
            cfg.mcp.enabled = Some(enabled);
        }
        if let Some(import_external) = mcp.import_external {
            cfg.mcp.import_external = import_external;
        }
        if let Some(idle_shutdown_secs) = mcp.idle_shutdown_secs {
            cfg.mcp.idle_shutdown_secs = idle_shutdown_secs;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_dto_projects_all_sections() {
        let mut cfg = Config::default();
        cfg.auto_compact_threshold = 0.95;
        cfg.goals.max_token_budget = Some(300);

        let dto = to_dto(&cfg);
        assert_eq!(dto.goals.max_token_budget, Some(300));
        assert!((dto.auto_compact_threshold - 0.95).abs() < f64::EPSILON);
    }

    #[test]
    fn tool_allowlist_patch_and_projection() {
        let mut cfg = Config::default();
        let patch: ConfigPatch = serde_json::from_value(serde_json::json!({
            "toolAllowlistEnabled": true, "toolAllowlist": ["read"]
        }))
        .unwrap();
        apply_patch(&mut cfg, &patch).unwrap();
        let dto = to_dto(&cfg);
        assert!(dto.tool_allowlist_enabled);
        assert_eq!(dto.tool_allowlist, vec!["read"]);
        apply_patch(
            &mut cfg,
            &serde_json::from_value(serde_json::json!({"toolAllowlist": []})).unwrap(),
        )
        .unwrap();
        assert!(cfg.tool_allowlist_enabled);
        assert!(cfg.tool_allowlist.is_empty());
    }

    #[test]
    fn apply_patch_writes_exec_and_idle_unload() {
        let mut cfg = Config::default();
        assert_eq!(cfg.exec.default_shell, None);
        let patch = ConfigPatch {
            exec: Some(qaqh_config_schema::profile::ExecPatch {
                default_shell: Some("Bash".into()),
                shell_paths: Some(std::collections::BTreeMap::from([(
                    "PWSH".into(),
                    Some(r"D:\tools\pwsh-rs.exe".into()),
                )])),
            }),
            session_idle_unload_secs: Some(900),
            soft_handoff_tokens: Some(300_000),
            ..Default::default()
        };
        apply_patch(&mut cfg, &patch).expect("apply");

        assert_eq!(cfg.exec.default_shell.as_deref(), Some("bash"));
        assert_eq!(
            cfg.exec.shell_paths.get("pwsh").map(String::as_str),
            Some(r"D:\tools\pwsh-rs.exe")
        );
        assert_eq!(cfg.session_idle_unload_secs, 900);
        assert_eq!(cfg.soft_handoff_tokens, 300_000);
        assert_eq!(to_dto(&cfg).soft_handoff_tokens, 300_000);

        let auto = ConfigPatch {
            exec: Some(qaqh_config_schema::profile::ExecPatch {
                default_shell: Some("auto".into()),
                shell_paths: Some(std::collections::BTreeMap::from([("pwsh".into(), None)])),
            }),
            session_idle_unload_secs: Some(0),
            soft_handoff_tokens: Some(0),
            ..Default::default()
        };
        apply_patch(&mut cfg, &auto).expect("apply");
        assert_eq!(cfg.exec.default_shell, None);
        assert!(cfg.exec.shell_paths.is_empty());
        assert_eq!(cfg.session_idle_unload_secs, 0);
        assert_eq!(cfg.soft_handoff_tokens, 0);
    }

    #[test]
    fn apply_patch_writes_sandbox() {
        let mut cfg = Config::default();
        assert!(cfg.sandbox.enabled);
        assert!(!cfg.sandbox.allow_network);
        let patch = ConfigPatch {
            sandbox: Some(qaqh_config_schema::profile::SandboxPatch {
                enabled: Some(false),
                allow_network: Some(true),
            }),
            ..Default::default()
        };
        apply_patch(&mut cfg, &patch).expect("apply sandbox false");
        assert!(!cfg.sandbox.enabled);
        assert!(cfg.sandbox.allow_network);
        assert!(!to_dto(&cfg).sandbox.enabled);
        assert!(to_dto(&cfg).sandbox.allow_network);

        let patch_on = ConfigPatch {
            sandbox: Some(qaqh_config_schema::profile::SandboxPatch {
                enabled: Some(true),
                allow_network: Some(false),
            }),
            ..Default::default()
        };
        apply_patch(&mut cfg, &patch_on).expect("apply sandbox true");
        assert!(cfg.sandbox.enabled);
        assert!(!cfg.sandbox.allow_network);
        assert!(to_dto(&cfg).sandbox.enabled);
        assert!(!to_dto(&cfg).sandbox.allow_network);
    }

    #[test]
    fn apply_patch_goals_partial_and_budget_clear() {
        let mut cfg = Config::default();
        cfg.goals.max_token_budget = Some(120);
        let patch = ConfigPatch {
            goals: Some(qaqh_config_schema::profile::GoalsPatch {
                enabled: Some(false),
                max_token_budget: Some(None),
            }),
            ..Default::default()
        };
        apply_patch(&mut cfg, &patch).expect("apply");
        assert!(!cfg.goals.enabled);
        assert_eq!(cfg.goals.max_token_budget, None);
    }

    #[test]
    fn apply_patch_rejects_invalid_before_mutating() {
        let mut cfg = Config {
            auto_compact_threshold: 0.75,
            ..Default::default()
        };
        let bad = ConfigPatch {
            auto_compact_threshold: Some(1.5),
            ..Default::default()
        };
        assert!(apply_patch(&mut cfg, &bad).is_err());
        assert!((cfg.auto_compact_threshold - 0.75).abs() < f64::EPSILON);
    }
}
