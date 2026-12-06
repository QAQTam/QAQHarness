
use std::collections::BTreeMap;
use std::path::Path;

use crate::config::{McpConfig, McpServerConfig, McpServerOrigin, McpTransportKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalSource {
    Codex,
    ClaudeUser,
    ClaudeProject,

    Opencode,

    Marketplace,

    Generic,
}

impl ExternalSource {

    pub fn merge_prefix(self) -> &'static str {
        match self {
            ExternalSource::Codex => "ext-codex-",
            ExternalSource::ClaudeUser => "ext-claude-",
            ExternalSource::ClaudeProject => "ext-claproj-",
            ExternalSource::Opencode => "ext-opencode-",
            ExternalSource::Marketplace => "ext-market-",
            ExternalSource::Generic => "ext-generic-",
        }
    }

    pub fn from_flag(self) -> &'static str {
        match self {
            ExternalSource::Codex => "codex",
            ExternalSource::ClaudeUser => "claude",
            ExternalSource::ClaudeProject => "claude-project",
            ExternalSource::Opencode => "opencode",
            ExternalSource::Marketplace => "marketplace",
            ExternalSource::Generic => "generic",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExternalServer {

    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,

    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub source: ExternalSource,
    pub enabled: bool,
}

impl ExternalServer {

    pub fn to_server_config(&self) -> Result<McpServerConfig, String> {
        let transport = match (self.command.trim().is_empty(), self.url.trim().is_empty()) {
            (false, true) => McpTransportKind::Stdio,
            (true, false) => McpTransportKind::Http,
            _ => {
                return Err(format!(
                    "external server {:?}: 需要 command（stdio）或 url（http）二者其一",
                    self.name
                ));
            }
        };
        Ok(McpServerConfig {
            transport,
            command: self.command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            url: self.url.clone(),
            headers: self.headers.clone(),
            tools: None,
            resources_enabled: true,
            default_timeout_secs: 60,
            max_concurrent_calls: 1,

            cwd: String::new(),
            enabled: self.enabled,
            origin: McpServerOrigin::External {
                source: self.source.from_flag().to_owned(),
            },
        })
    }
}

fn build_external(
    name: String,
    source: ExternalSource,
    command: Option<String>,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    url: String,
    headers: BTreeMap<String, String>,
    enabled: bool,
) -> Option<ExternalServer> {
    if !url.trim().is_empty() {
        return Some(ExternalServer {
            name,
            command: String::new(),
            args: vec![],
            env: BTreeMap::new(),
            url,
            headers,
            source,
            enabled,
        });
    }
    if let Some(command) = command.filter(|command| !command.trim().is_empty()) {
        return Some(ExternalServer {
            name,
            command,
            args,
            env,
            url: String::new(),
            headers: BTreeMap::new(),
            source,
            enabled,
        });
    }
    log::warn!("[mcp import] {source:?} server {name:?}: 缺 url 与 command，跳过（不再静默丢弃）");
    None
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return None;
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) => Some(value),
        Err(_) => {
            log::warn!("[mcp import] {} 解析失败，跳过 JSON 源", path.display());
            None
        }
    }
}

fn parse_json_entry(
    name: &str,
    entry: &serde_json::Value,
    source: ExternalSource,
) -> Option<ExternalServer> {
    let obj = entry.as_object()?;
    let server_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if server_type.eq_ignore_ascii_case("sse") {

        log::warn!(
            "[mcp import] {source:?} server {name:?}: 旧版 HTTP+SSE 未支持，将按 Streamable HTTP 尝试（可能连不上）"
        );
    }
    let url = obj
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    let headers = string_map(obj.get("headers"));
    let (command, args) = match obj.get("command") {
        Some(value) if value.is_array() => {
            let parts: Vec<String> = value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part.as_str().map(str::to_owned))
                .collect();
            let mut iter = parts.into_iter();
            (iter.next(), iter.collect())
        }
        Some(value) if value.is_string() => (
            value.as_str().map(str::to_owned),
            obj.get("args")
                .and_then(|v| v.as_array())
                .map(|args| {
                    args.iter()
                        .filter_map(|arg| arg.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        _ => (None, Vec::new()),
    };
    let env = string_map(obj.get("env").or_else(|| obj.get("environment")));
    let enabled = !json_entry_disabled(obj);
    build_external(
        name.to_owned(),
        source,
        command,
        args,
        env,
        url,
        headers,
        enabled,
    )
}

fn json_entry_disabled(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    obj.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false)
        || obj.get("enabled").and_then(|v| v.as_bool()) == Some(false)
}

fn collect_json_entries(
    value: &serde_json::Value,
    key: &str,
    source: ExternalSource,
    opencode_semantics: bool,
) -> Vec<ExternalServer> {
    let Some(servers) = value.get(key).and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, entry)| {
            if opencode_semantics {
                if entry.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    return None;
                }
                let server_type = entry
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("local");
                if server_type != "local" && server_type != "remote" {
                    log::warn!(
                        "[mcp import] opencode server {name:?}: 未知 type {server_type:?}，跳过"
                    );
                    return None;
                }
            }
            parse_json_entry(name, entry, source)
        })
        .collect()
}

pub fn scan_codex(path: &Path) -> Vec<ExternalServer> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        log::warn!("[mcp import] {} 解析失败，跳过 codex 源", path.display());
        return Vec::new();
    };
    let Some(servers) = value.get("mcp_servers").and_then(|v| v.as_table()) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, entry)| {
            let command = entry
                .get("command")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let args = entry
                .get("args")
                .and_then(|v| v.as_array())
                .map(|args| {
                    args.iter()
                        .filter_map(|arg| arg.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let url = entry
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let enabled = entry.get("enabled").and_then(|v| v.as_bool()) != Some(false);
            build_external(
                name.clone(),
                ExternalSource::Codex,
                command,
                args,
                toml_string_map(entry.get("env")),
                url,
                toml_string_map(entry.get("headers")),
                enabled,
            )
        })
        .collect()
}

pub fn scan_claude(path: &Path, source: ExternalSource) -> Vec<ExternalServer> {
    let Some(value) = read_json(path) else {
        return Vec::new();
    };
    collect_json_entries(&value, "mcpServers", source, false)
}

pub fn scan_opencode(path: &Path) -> Vec<ExternalServer> {
    let Some(value) = read_json(path) else {
        return Vec::new();
    };
    collect_json_entries(&value, "mcp", ExternalSource::Opencode, true)
}

pub fn scan_generic_json(path: &Path, source: ExternalSource) -> Vec<ExternalServer> {
    let Some(value) = read_json(path) else {
        return Vec::new();
    };
    for key in ["mcpServers", "mcp", "context_servers", "servers"] {
        if value.get(key).and_then(|v| v.as_object()).is_some() {
            return collect_json_entries(&value, key, source, false);
        }
    }
    Vec::new()
}

#[derive(Debug, Clone)]
pub struct UserPaths {
    pub codex: std::path::PathBuf,
    pub claude: std::path::PathBuf,
    pub opencode: std::path::PathBuf,
}

pub fn default_user_paths() -> UserPaths {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    UserPaths {
        codex: Path::new(&home).join(".codex").join("config.toml"),
        claude: Path::new(&home).join(".claude.json"),
        opencode: Path::new(&home)
            .join(".config")
            .join("opencode")
            .join("opencode.json"),
    }
}

fn string_map(value: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    value
        .and_then(|v| v.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn toml_string_map(value: Option<&toml::Value>) -> BTreeMap<String, String> {
    value
        .and_then(|v| v.as_table())
        .map(|table| {
            table
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub merged: Vec<String>,
    pub skipped_collisions: Vec<String>,
    pub skipped_invalid: Vec<String>,
    pub skipped_disabled: Vec<String>,
}

pub fn merge_external(cfg: &mut McpConfig, paths: &UserPaths) -> Option<MergeReport> {
    if !cfg.import_external {
        return None;
    }
    let mut report = MergeReport::default();
    let mut candidates = scan_codex(&paths.codex);
    candidates.extend(scan_claude(&paths.claude, ExternalSource::ClaudeUser));
    candidates.extend(scan_opencode(&paths.opencode));
    for external in candidates {
        let merged_name = format!("{}{}", external.source.merge_prefix(), external.name);
        if !external.enabled {
            report.skipped_disabled.push(merged_name);
            continue;
        }
        if cfg.servers.contains_key(&merged_name) {
            report.skipped_collisions.push(merged_name);
            continue;
        }
        match external.to_server_config() {
            Ok(server_cfg) => {
                cfg.servers.insert(merged_name.clone(), server_cfg);
                report.merged.push(merged_name);
            }
            Err(reason) => report
                .skipped_invalid
                .push(format!("{}: {reason}", external.name)),
        }
    }
    Some(report)
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub imported: Vec<String>,
    pub skipped_existing: Vec<String>,
    pub rejected: Vec<String>,
}

pub fn import_servers(
    servers: &[ExternalServer],
    confirm: &dyn Fn(&ExternalServer) -> bool,
    config: &mut McpConfig,
    secrets: &crate::secrets::SecretStore,
) -> Result<ImportReport, String> {
    let mut report = ImportReport::default();
    for external in servers {
        if !confirm(external) {
            report.rejected.push(external.name.clone());
            continue;
        }
        if config.servers.contains_key(&external.name) {
            report.skipped_existing.push(external.name.clone());
            continue;
        }
        let mut server_cfg = external.to_server_config()?;

        let mut env = BTreeMap::new();
        for (key, plaintext) in &server_cfg.env {
            let secret_name = format!("mcp-{}-{}", external.name, key.to_lowercase());
            secrets.set_mcp(&secret_name, plaintext)?;
            env.insert(key.clone(), format!("${{secret:{secret_name}}}"));
        }
        server_cfg.env = env;
        config.servers.insert(external.name.clone(), server_cfg);
        report.imported.push(external.name.clone());
    }

    if !report.imported.is_empty() {
        config.enabled = Some(true);
    }
    Ok(report)
}
