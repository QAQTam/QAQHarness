
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use qaqh_config_schema::acp::{PRESET_AGY_ID, load_acp_config};
use qaqh_config_schema::{AcpAgentConfig, ConfigStore};
use qaqh_protocol::{AcpAgentOrigin, AcpAgentView, AcpAvailability, AcpProbeResultView};

pub(crate) fn collect_views(
    config: &qaqh_config_schema::AcpConfig,
    probes: &BTreeMap<String, Result<AcpProbeResultView, String>>,
) -> Vec<AcpAgentView> {
    let mut ordered: Vec<AcpAgentConfig> = Vec::new();
    let agy = match &config.preset_override {
        Some(overridden) => {
            let mut preset = overridden.clone();
            preset.preset = true;
            preset.id = PRESET_AGY_ID.to_string();
            preset
        }
        None => AcpAgentConfig::preset_agy(),
    };
    ordered.push(agy);
    for agent in config.agents.values() {
        ordered.push(agent.clone());
    }
    ordered
        .into_iter()
        .map(|agent| to_view(agent, config, probes))
        .collect()
}

fn to_view(
    agent: AcpAgentConfig,
    config: &qaqh_config_schema::AcpConfig,
    probes: &BTreeMap<String, Result<AcpProbeResultView, String>>,
) -> AcpAgentView {
    let probe = probes.get(&agent.id).cloned();
    let last_probe = probe
        .as_ref()
        .and_then(|result| result.as_ref().ok().cloned());
    let (availability, probe_failure) = if !agent.enabled {
        (AcpAvailability::Disabled, None)
    } else {
        match resolve_command(&agent.command, &config.extra_search_paths) {
            Some(path) => match &probe {
                Some(Err(reason)) => (
                    AcpAvailability::ProbeFailed {
                        reason: reason.clone(),
                    },
                    Some(reason.clone()),
                ),
                _ => (
                    AcpAvailability::Ready {
                        resolved_path: path.to_string_lossy().into_owned(),
                    },
                    None,
                ),
            },
            None => (AcpAvailability::NotFound, None),
        }
    };
    let _ = probe_failure;
    AcpAgentView {
        id: agent.id,
        display_name: agent.display_name,
        command: agent.command,
        args: agent.args,
        env: agent.env.into_iter().collect(),
        enabled: agent.enabled,
        origin: if agent.preset {
            AcpAgentOrigin::Preset
        } else {
            AcpAgentOrigin::Custom
        },
        availability,
        last_probe,
    }
}

pub(crate) fn resolve_command(command: &str, extra_search_paths: &[String]) -> Option<PathBuf> {
    if command.trim().is_empty() {
        return None;
    }
    let path = Path::new(command);
    if path.is_absolute() || command.contains('/') || command.contains('\\') {
        return resolve_candidate(path, command);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(search) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&search));
    }
    dirs.extend(well_known_bin_dirs());
    for extra in extra_search_paths {
        let expanded = expand_home(extra);
        if !expanded.as_os_str().is_empty() {
            dirs.push(expanded);
        }
    }
    dirs.into_iter()
        .find_map(|dir| resolve_candidate(&dir.join(command), command))
}

/// Windows 的 `Command::new("agy")` 会按 `PATHEXT` 解析到 `agy.exe`；手动探测必须
/// 复刻同一语义，否则内置预设在 Windows 上永远显示「未检测到」。
fn resolve_candidate(
    candidate: &Path,
    #[cfg_attr(not(windows), allow(unused_variables))] command: &str,
) -> Option<PathBuf> {
    if is_executable_file(candidate) {
        return Some(candidate.to_path_buf());
    }
    #[cfg(windows)]
    {
        if Path::new(command).extension().is_none() {
            let base = candidate.to_string_lossy();
            for extension in pathext_extensions() {
                let with_extension = PathBuf::from(format!("{base}{extension}"));
                if is_executable_file(&with_extension) {
                    return Some(with_extension);
                }
            }
        }
    }
    None
}

#[cfg(windows)]
fn pathext_extensions() -> Vec<String> {
    let pathext = std::env::var_os("PATHEXT")
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".into());
    std::env::split_paths(&pathext)
        .map(|extension| extension.to_string_lossy().trim().to_string())
        .filter(|extension| !extension.is_empty())
        .collect()
}

fn well_known_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        let home = PathBuf::from(home);
        for rel in [".local/bin", ".cargo/bin", ".npm-global/bin", "bin", ".bun/bin"] {
            dirs.push(home.join(rel));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
    }
    #[cfg(windows)]
    {
        // `agy` 官方安装器落在 `%LOCALAPPDATA%\agy\bin`，HOME 下找不到。
        for key in ["LOCALAPPDATA", "APPDATA", "USERPROFILE"] {
            if let Some(root) = std::env::var_os(key).filter(|root| !root.is_empty()) {
                let root = PathBuf::from(root);
                dirs.push(root.join("agy").join("bin"));
                dirs.push(root.join("bin"));
                dirs.push(root.join(".cargo").join("bin"));
                dirs.push(root.join(".bun").join("bin"));
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/usr/bin"));
    dirs
}

fn expand_home(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty())
    {
        return PathBuf::from(home).join(rest);
    }
    #[cfg(windows)]
    {
        // 配置与 PATH 中常见未展开的 `%LOCALAPPDATA%\agy\bin` 字面量。
        if let Some(end) = trimmed.strip_prefix('%').and_then(|rest| rest.find('%')) {
            let key = &trimmed[1..end + 1];
            if let Some(root) = std::env::var_os(key).filter(|root| !root.is_empty()) {
                let tail = trimmed[end + 2..].trim_start_matches(|c| c == '\\' || c == '/');
                return PathBuf::from(root).join(tail);
            }
        }
    }
    PathBuf::from(trimmed)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

pub(crate) fn load_from_store(store: &ConfigStore) -> Result<qaqh_config_schema::AcpConfig, String> {
    load_acp_config(store)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_exposes_agy_preset() {
        let views = collect_views(&qaqh_config_schema::AcpConfig::default(), &BTreeMap::new());
        assert_eq!(views.len(), 1);
        let agy = &views[0];
        assert_eq!(agy.id, "agy");
        assert_eq!(agy.display_name, "Antigravity CLI (ACP)");
        assert_eq!(agy.command, "agy");
        assert_eq!(agy.args, vec!["acp".to_string()]);
        assert_eq!(agy.origin, AcpAgentOrigin::Preset);
        assert!(agy.enabled);
        assert!(
            matches!(agy.availability, AcpAvailability::NotFound | AcpAvailability::Ready { .. }),
            "unexpected availability: {:?}",
            agy.availability
        );
    }

    #[test]
    fn disabled_and_probe_failed_states_are_explicit() {
        let mut config = qaqh_config_schema::AcpConfig::default();
        config.agents.insert(
            "custom".to_string(),
            AcpAgentConfig {
                id: "custom".to_string(),
                display_name: "Custom".to_string(),
                command: "definitely-not-installed-xyz".to_string(),
                args: vec![],
                env: BTreeMap::new(),
                enabled: false,
                preset: false,
            },
        );
        let views = collect_views(&config, &BTreeMap::new());
        let custom = views.iter().find(|view| view.id == "custom").expect("custom");
        assert_eq!(custom.availability, AcpAvailability::Disabled);

        config.agents.get_mut("custom").expect("custom").enabled = true;
        let views = collect_views(&config, &BTreeMap::new());
        let custom = views.iter().find(|view| view.id == "custom").expect("custom");
        assert_eq!(custom.availability, AcpAvailability::NotFound);

        let mut probes = BTreeMap::new();
        probes.insert(
            PRESET_AGY_ID.to_string(),
            Err("spawn failed".to_string()),
        );
        let views = collect_views(&qaqh_config_schema::AcpConfig::default(), &probes);
        match &views[0].availability {
            AcpAvailability::ProbeFailed { reason } if reason == "spawn failed" => {}
            other => panic!("expected ProbeFailed, got {other:?}"),
        }
    }

    #[test]
    fn resolves_absolute_path_and_rejects_non_executable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("fake-acp");
        std::fs::write(&script, b"#!/bin/sh\nexit 0\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).expect("chmod");
        }
        let resolved = resolve_command(script.to_string_lossy().as_ref(), &[]);
        assert_eq!(resolved.as_deref(), Some(script.as_path()));
        assert!(resolve_command(dir.path().to_string_lossy().as_ref(), &[]).is_none());
    }

    /// 红→绿反证：旧实现只做 `dir.join("agy")` 精确匹配，Windows 上只有 `agy.exe`
    /// 时必红；按 PATHEXT 探测后变绿。
    #[cfg(windows)]
    #[test]
    fn resolves_windows_pathext_executable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("fake-acp.exe");
        std::fs::write(&exe, b"MZ").expect("write");
        let extra = vec![dir.path().to_string_lossy().into_owned()];
        let resolved = resolve_command("fake-acp", &extra).expect("resolved");
        // PATHEXT 是大写，解析出的文件名可能是 `fake-acp.EXE`；Windows 文件系统大小写不敏感。
        assert!(resolved.is_file(), "not a file: {resolved:?}");
        assert!(
            resolved
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("fake-acp.exe")),
            "unexpected resolution: {resolved:?}"
        );
    }

    /// 红→绿反证：旧 `expand_home` 不认 Windows `%VAR%`，配置里的
    /// `%LOCALAPPDATA%\agy\bin` 被当成字面量路径，必红。
    #[cfg(windows)]
    #[test]
    fn expands_windows_percent_variable_in_extra_search_paths() {
        let root = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
        let expanded = expand_home("%LOCALAPPDATA%\\agy\\bin");
        assert_eq!(expanded, PathBuf::from(root).join("agy").join("bin"));
    }
}
