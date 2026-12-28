//! 设置开关同帧乐观投影：补丁先落到 `DaemonStore::config`，权威 `FullDocument` 到达覆盖，
//! 写失败时按需重取权威配置回滚（仅在确有乐观投影时触发，避免 LoadFull 自身失败造成重取环）。

use qaqh_config_schema::profile::{ConfigDto, ConfigPatch};

use crate::daemon::DaemonStore;

/// 设置写口：校验 → 同帧乐观投影 → 发出唯一 `PatchFull`。
pub(crate) fn save(daemon: &mut DaemonStore, patch: ConfigPatch) -> Result<(), String> {
    patch.validate()?;
    if let Some(config) = daemon.config.as_mut() {
        apply(config, &patch);
        daemon.config_optimistic = true;
    }
    daemon
        .requests
        .unbounded_send(crate::daemon::config_patch_request(&patch))
        .map_err(|_| "设置连接已断开".into())
}

/// 把补丁里的标量/嵌套标量字段同帧投影进当前配置快照；服务器端校验与失败回滚仍归权威。
pub(crate) fn apply(config: &mut ConfigDto, patch: &ConfigPatch) {
    if let Some(value) = patch.auto_compact_threshold {
        config.auto_compact_threshold = value;
    }
    if let Some(value) = patch.soft_handoff_tokens {
        config.soft_handoff_tokens = value;
    }
    if let Some(level) = patch
        .permission_level
        .and_then(|level| u8::try_from(level).ok())
    {
        config.permission_level = level;
    }
    if let Some(secs) = patch.session_idle_unload_secs {
        config.session_idle_unload_secs = secs;
    }
    if let Some(enabled) = patch.tool_allowlist_enabled {
        config.tool_allowlist_enabled = enabled;
    }
    if let Some(tools) = &patch.tool_allowlist {
        config.tool_allowlist = tools.clone();
    }
    if let Some(sandbox) = &patch.sandbox
        && let Some(enabled) = sandbox.enabled
    {
        config.sandbox.enabled = enabled;
    }
    if let Some(goals) = &patch.goals {
        if let Some(enabled) = goals.enabled {
            config.goals.enabled = enabled;
        }
        if let Some(budget) = goals.max_token_budget {
            config.goals.max_token_budget = budget;
        }
    }
    if let Some(exec) = &patch.exec {
        if let Some(shell) = &exec.default_shell {
            let shell = shell.trim().to_ascii_lowercase();
            config.exec.default_shell = (!shell.is_empty() && shell != "auto").then_some(shell);
        }
        if let Some(paths) = &exec.shell_paths {
            for (dialect, value) in paths {
                let key = dialect.trim().to_ascii_lowercase();
                match value.as_deref().map(str::trim) {
                    Some(path) if !path.is_empty() => {
                        config.exec.shell_paths.insert(key, path.to_string());
                    }
                    _ => {
                        config.exec.shell_paths.remove(&key);
                    }
                }
            }
        }
    }
    if let Some(mcp) = &patch.mcp {
        if let Some(enabled) = mcp.enabled {
            config.mcp.enabled = enabled;
        }
        if let Some(import_external) = mcp.import_external {
            config.mcp.import_external = import_external;
        }
        if let Some(secs) = mcp.idle_shutdown_secs {
            config.mcp.idle_shutdown_secs = secs;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_config_schema::profile::{GoalsPatch, McpPatch, SandboxPatch};

    #[test]
    fn apply_projects_scalar_and_nested_switch_patches() {
        let mut config = ConfigDto::default();
        apply(
            &mut config,
            &ConfigPatch {
                auto_compact_threshold: Some(0.82),
                soft_handoff_tokens: Some(12_000),
                permission_level: Some(3),
                tool_allowlist_enabled: Some(true),
                tool_allowlist: Some(vec!["read_file".into(), "write_file".into()]),
                session_idle_unload_secs: Some(900),
                sandbox: Some(SandboxPatch {
                    enabled: Some(true),
                    allow_network: None,
                }),
                goals: Some(GoalsPatch {
                    enabled: Some(true),
                    max_token_budget: Some(Some(50_000)),
                }),
                mcp: Some(McpPatch {
                    auto_mode: None,
                    enabled: Some(true),
                    import_external: Some(false),
                    idle_shutdown_secs: Some(600),
                }),
                ..Default::default()
            },
        );
        assert!((config.auto_compact_threshold - 0.82).abs() < f64::EPSILON);
        assert_eq!(config.soft_handoff_tokens, 12_000);
        assert_eq!(config.permission_level, 3);
        assert!(config.tool_allowlist_enabled);
        assert_eq!(
            config.tool_allowlist,
            vec!["read_file".to_string(), "write_file".to_string()]
        );
        assert_eq!(config.session_idle_unload_secs, 900);
        assert!(config.sandbox.enabled);
        assert!(config.goals.enabled);
        assert_eq!(config.goals.max_token_budget, Some(50_000));
        assert!(config.mcp.enabled);
        assert!(!config.mcp.import_external);
        assert_eq!(config.mcp.idle_shutdown_secs, 600);
    }

    #[test]
    fn apply_projects_and_clears_exec_shell_paths() {
        let mut config = ConfigDto::default();
        let mut paths = std::collections::BTreeMap::new();
        paths.insert("PWSH".to_owned(), Some(r"D:\tools\pwsh-rs.exe".to_owned()));
        paths.insert("bash".to_owned(), Some(r"C:\Git\bin\bash.exe".to_owned()));
        apply(
            &mut config,
            &ConfigPatch {
                exec: Some(qaqh_config_schema::profile::ExecPatch {
                    default_shell: None,
                    shell_paths: Some(paths),
                }),
                ..Default::default()
            },
        );
        assert_eq!(
            config.exec.shell_paths.get("pwsh").map(String::as_str),
            Some(r"D:\tools\pwsh-rs.exe")
        );
        assert_eq!(
            config.exec.shell_paths.get("bash").map(String::as_str),
            Some(r"C:\Git\bin\bash.exe")
        );

        let mut clear = std::collections::BTreeMap::new();
        clear.insert("pwsh".to_owned(), None);
        apply(
            &mut config,
            &ConfigPatch {
                exec: Some(qaqh_config_schema::profile::ExecPatch {
                    default_shell: None,
                    shell_paths: Some(clear),
                }),
                ..Default::default()
            },
        );
        assert!(!config.exec.shell_paths.contains_key("pwsh"));
        assert!(config.exec.shell_paths.contains_key("bash"));
    }

    #[test]
    fn apply_normalizes_and_clears_default_shell() {
        let mut config = ConfigDto::default();
        apply(
            &mut config,
            &ConfigPatch {
                exec: Some(qaqh_config_schema::profile::ExecPatch {
                    default_shell: Some(" Bash ".to_owned()),
                    shell_paths: None,
                }),
                ..Default::default()
            },
        );
        assert_eq!(config.exec.default_shell.as_deref(), Some("bash"));

        apply(
            &mut config,
            &ConfigPatch {
                exec: Some(qaqh_config_schema::profile::ExecPatch {
                    default_shell: Some("auto".to_owned()),
                    shell_paths: None,
                }),
                ..Default::default()
            },
        );
        assert_eq!(config.exec.default_shell, None);
    }

    #[test]
    fn apply_leaves_untouched_fields_and_rejects_out_of_range_permission_level() {
        let mut config = ConfigDto {
            permission_level: 2,
            auto_compact_threshold: 0.5,
            ..Default::default()
        };
        apply(
            &mut config,
            &ConfigPatch {
                permission_level: Some(300),
                ..Default::default()
            },
        );
        assert_eq!(config.permission_level, 2, "越权档位不得写进本地投影");
        assert!((config.auto_compact_threshold - 0.5).abs() < f64::EPSILON);
    }
}
