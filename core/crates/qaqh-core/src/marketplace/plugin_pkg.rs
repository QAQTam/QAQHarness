use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use qaqh_config::config::{McpServerConfig, McpServerOrigin, McpTransportKind};

use super::manifest::validate_name;

pub const PLUGIN_MANIFEST_CANDIDATES: [&str; 2] =
    [".codex-plugin/plugin.json", ".claude-plugin/plugin.json"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HooksSummary {
    pub events: u32,
    pub entries: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginMcpServer {
    pub name: String,
    pub config: McpServerConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPackage {
    pub name: String,
    pub version: String,
    pub description: String,
    pub manifest_path: Option<PathBuf>,
    pub skills: Vec<String>,
    pub commands: Vec<CommandProjection>,
    pub mcp_servers: Vec<PluginMcpServer>,
    pub hooks: HooksSummary,
}

impl PluginPackage {
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.commands.is_empty()
            && self.mcp_servers.is_empty()
            && self.hooks.entries == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandProjection {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

pub fn probe(
    plugin_root: &Path,
    marketplace: &str,
    plugin: &str,
) -> Result<PluginPackage, String> {
    let normalized_root = qaqh_config_schema::platform::strip_trailing_separators(plugin_root);
    qaqh_config_schema::platform::reject_link_or_reparse(&normalized_root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("插件目录不存在: {}", plugin_root.display())
        } else {
            format!(
                "插件目录不得是符号链接/重解析点或不可访问（防越界）: {}: {error}",
                plugin_root.display()
            )
        }
    })?;
    if !std::fs::symlink_metadata(&normalized_root)
        .map_err(|error| format!("无法校验插件目录 {}: {error}", plugin_root.display()))?
        .is_dir()
    {
        return Err(format!("插件路径不是目录: {}", plugin_root.display()));
    }
    let plugin_root = normalized_root.as_path();
    validate_name(marketplace, "marketplace name")?;
    validate_name(plugin, "plugin name")?;

    let (manifest, manifest_path) = read_manifest(plugin_root)?;
    let name = manifest
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| plugin.to_owned());
    validate_name(&name, "plugin package name")?;

    let skills = collect_skill_dirs(plugin_root)?;
    let commands = collect_commands(plugin_root)?;
    let mcp_servers = collect_mcp_servers(plugin_root, &manifest, marketplace, plugin)?;
    let hooks = collect_hooks(plugin_root)?;

    let package = PluginPackage {
        name,
        version: manifest.version.unwrap_or_default(),
        description: manifest.description.unwrap_or_default(),
        manifest_path,
        skills,
        commands,
        mcp_servers,
        hooks,
    };
    if package.is_empty() {
        return Err(format!(
            "插件 {plugin:?} 无可投影内容（skills/ commands/ .mcp.json hooks/ 均缺失）"
        ));
    }
    Ok(package)
}

#[derive(Debug, Default, serde::Deserialize)]
struct PluginManifest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "mcpServers")]
    mcp_servers: Option<serde_json::Value>,
}

fn read_manifest(plugin_root: &Path) -> Result<(PluginManifest, Option<PathBuf>), String> {
    for relative in PLUGIN_MANIFEST_CANDIDATES {
        let path = plugin_root.join(relative);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let manifest: PluginManifest = serde_json::from_str(&text)
            .map_err(|error| format!("parse {}: {error}", path.display()))?;
        return Ok((manifest, Some(path)));
    }
    Ok((PluginManifest::default(), None))
}

fn collect_skill_dirs(plugin_root: &Path) -> Result<Vec<String>, String> {
    let dir = plugin_root.join("skills");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let entries = std::fs::read_dir(&dir).map_err(|error| format!("read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        if !path.is_dir() {
            return Err(format!(
                "skills/ 下出现非目录项（插件包结构错误）: {}",
                path.display()
            ));
        }
        let skill_md = path.join("SKILL.md");
        if !skill_md.is_file() {
            return Err(format!(
                "技能目录缺少 SKILL.md: {}",
                path.display()
            ));
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        validate_name(&name, "skill directory name")?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}

fn collect_commands(plugin_root: &Path) -> Result<Vec<CommandProjection>, String> {
    let dir = plugin_root.join("commands");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let entries = std::fs::read_dir(&dir).map_err(|error| format!("read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("命令文件名非 UTF-8: {}", path.display()))?
            .to_owned();
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let (name, description) = command_frontmatter(&text, &stem);
        out.push(CommandProjection {
            name,
            description,
            path,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn command_frontmatter(text: &str, stem: &str) -> (String, String) {
    let mut name = stem.to_owned();
    let mut description = format!("/{stem} command");
    let Some(rest) = text.strip_prefix("---") else {
        return (name, description);
    };
    let Some((front, _body)) = rest.split_once("\n---") else {
        return (name, description);
    };
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'').trim();
        match key.trim() {
            "name" if !value.is_empty() => name = value.to_owned(),
            "description" if !value.is_empty() => description = value.to_owned(),
            _ => {}
        }
    }
    (name, description)
}

fn collect_mcp_servers(
    plugin_root: &Path,
    manifest: &PluginManifest,
    marketplace: &str,
    plugin: &str,
) -> Result<Vec<PluginMcpServer>, String> {
    let value = match &manifest.mcp_servers {
        Some(value) => Some(value.clone()),
        None => {
            let path = plugin_root.join(".mcp.json");
            if path.is_file() {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("read {}: {error}", path.display()))?;
                Some(
                    serde_json::from_str(&text)
                        .map_err(|error| format!("parse {}: {error}", path.display()))?,
                )
            } else {
                None
            }
        }
    };
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let servers = value
        .get("mcpServers")
        .or_else(|| value.get("servers"))
        .unwrap_or(&value);
    let Some(map) = servers.as_object() else {
        return Err("插件 MCP 配置必须是对象（server 名 -> 定义）".to_string());
    };
    let mut out = Vec::new();
    for (name, entry) in map {
        validate_name(name, "plugin mcp server name")?;
        out.push(PluginMcpServer {
            name: name.clone(),
            config: server_config(name, entry, marketplace, plugin)?,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn server_config(
    name: &str,
    entry: &serde_json::Value,
    marketplace: &str,
    plugin: &str,
) -> Result<McpServerConfig, String> {
    let obj = entry
        .as_object()
        .ok_or_else(|| format!("插件 MCP server {name:?} 定义必须是对象"))?;
    let url = obj
        .get("url")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();
    let command = obj
        .get("command")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();
    if !url.is_empty() && !command.is_empty() {
        return Err(format!("插件 MCP server {name:?}: command 与 url 互斥"));
    }
    let (transport, command, args) = if !url.is_empty() {
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("unix://"))
        {
            return Err(format!(
                "插件 MCP server {name:?}: url 必须以 http:// / https:// / unix:// 开头"
            ));
        }
        (McpTransportKind::Http, String::new(), Vec::new())
    } else if !command.is_empty() {
        let args = obj
            .get("args")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        (McpTransportKind::Stdio, command, args)
    } else {
        return Err(format!(
            "插件 MCP server {name:?}: 需要 command（stdio）或 url（http）"
        ));
    };
    Ok(McpServerConfig {
        transport,
        command,
        args,
        env: string_map(obj.get("env")),
        url,
        headers: string_map(obj.get("headers")),
        tools: None,
        resources_enabled: true,
        default_timeout_secs: 60,
        max_concurrent_calls: 1,
        cwd: String::new(),
        enabled: true,
        origin: McpServerOrigin::Plugin {
            marketplace: marketplace.to_owned(),
            plugin: plugin.to_owned(),
        },
    })
}

fn string_map(value: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    value
        .and_then(|value| value.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn collect_hooks(plugin_root: &Path) -> Result<HooksSummary, String> {
    let path = plugin_root.join("hooks/hooks.json");
    if !path.is_file() {
        return Ok(HooksSummary::default());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("parse {}: {error}", path.display()))?;
    let events = value
        .get("hooks")
        .and_then(|value| value.as_object())
        .or_else(|| value.as_object())
        .ok_or_else(|| format!("{}: hooks 必须是事件对象", path.display()))?;
    let mut summary = HooksSummary::default();
    for (event, entries) in events {
        let Some(entries) = entries.as_array() else {
            return Err(format!(
                "{}: hooks.{event} 必须是数组",
                path.display()
            ));
        };
        summary.events += 1;
        summary.entries += entries.len() as u32;
    }
    Ok(summary)
}#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    fn fixture(root: &Path) {
        write(
            &root.join(".claude-plugin/plugin.json"),
            r#"{ "name": "review-kit", "version": "1.2.0", "description": "review helpers" }"#,
        );
        write(&root.join("skills/triage/SKILL.md"), "---\nname: triage\n---\nbody");
        write(
            &root.join("commands/explain.md"),
            "---\ndescription: explain a diff\n---\nbody",
        );
        write(
            &root.join(".mcp.json"),
            r#"{ "mcpServers": { "review": { "command": "node", "args": ["server.js"], "env": { "TOKEN": "${secret:mcp-review-token}" } } } }"#,
        );
        write(
            &root.join("hooks/hooks.json"),
            r#"{ "hooks": { "PreToolUse": [ { "matcher": "write" } ], "PostToolUse": [ {}, {} ] } }"#,
        );
    }

    #[test]
    fn projects_all_four_component_kinds_from_a_claude_package() {
        let dir = tempfile::tempdir().unwrap();
        fixture(dir.path());
        let package = probe(dir.path(), "agents", "review-kit").unwrap();
        assert_eq!(package.name, "review-kit");
        assert_eq!(package.version, "1.2.0");
        assert_eq!(package.skills, vec!["triage".to_string()]);
        assert_eq!(package.commands.len(), 1);
        assert_eq!(package.commands[0].name, "explain");
        assert_eq!(package.commands[0].description, "explain a diff");
        assert_eq!(package.mcp_servers.len(), 1);
        assert_eq!(package.mcp_servers[0].name, "review");
        let server = &package.mcp_servers[0].config;
        assert!(
            matches!(
                &server.origin,
                McpServerOrigin::Plugin { marketplace, plugin }
                    if marketplace == "agents" && plugin == "review-kit"
            ),
            "插件贡献的 MCP server 必须带 plugin 来源: {:?}",
            server.origin
        );
        assert_eq!(server.env.get("TOKEN").unwrap(), "${secret:mcp-review-token}");
        assert_eq!(package.hooks.events, 2);
        assert_eq!(package.hooks.entries, 3);
    }

    #[test]
    fn manifestless_package_is_discovered_by_standard_layout() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("skills/solo/SKILL.md"), "---\nname: solo\n---\n");
        let package = probe(dir.path(), "agents", "solo").unwrap();
        assert_eq!(package.name, "solo");
        assert!(package.manifest_path.is_none());
    }

    #[test]
    fn command_frontmatter_is_backfilled_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("commands/bare.md"), "no frontmatter here");
        let package = probe(dir.path(), "agents", "bare").unwrap();
        assert_eq!(package.commands[0].name, "bare");
        assert_eq!(package.commands[0].description, "/bare command");
    }

    #[test]
    fn empty_or_structurally_broken_packages_fail_closed() {
        let empty = tempfile::tempdir().unwrap();
        assert!(probe(empty.path(), "agents", "empty").is_err());

        let bad_skill = tempfile::tempdir().unwrap();
        write(&bad_skill.path().join("skills/missing_manifest/README.md"), "x");
        assert!(
            probe(bad_skill.path(), "agents", "bad").is_err(),
            "技能目录缺 SKILL.md 必须报错"
        );

        let bad_mcp = tempfile::tempdir().unwrap();
        write(
            &bad_mcp.path().join(".mcp.json"),
            r#"{ "mcpServers": { "both": { "command": "node", "url": "https://x" } } }"#,
        );
        assert!(
            probe(bad_mcp.path(), "agents", "bad-mcp").is_err(),
            "command 与 url 互斥必须报错"
        );

        let bad_hooks = tempfile::tempdir().unwrap();
        write(
            &bad_hooks.path().join("hooks/hooks.json"),
            r#"{ "hooks": { "PreToolUse": { "not": "an array" } } }"#,
        );
        assert!(
            probe(bad_hooks.path(), "agents", "bad-hooks").is_err(),
            "hooks 事件必须是非空数组"
        );
    }

    #[test]
    fn invalid_package_names_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("skills/ok/SKILL.md"), "---\nname: ok\n---\n");
        assert!(probe(dir.path(), "agents", "../evil").is_err());
        assert!(probe(dir.path(), "Agents", "ok").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn probe_rejects_trailing_slash_junction_windows() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        std::fs::create_dir_all(real.join(".claude-plugin")).unwrap();
        std::fs::write(
            real.join(".claude-plugin/plugin.json"),
            r#"{"name":"demo"}"#,
        )
        .unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");

        let with_slash = std::path::PathBuf::from(format!("{}\\", link.display()));
        assert!(
            probe(&with_slash, "fixture", "demo").is_err(),
            "probe must reject trailing-slash junction"
        );
    }
}