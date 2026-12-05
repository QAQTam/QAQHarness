
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use qaqh_config::mcp_import::{
    self, ExternalServer, ExternalSource, UserPaths, import_servers, merge_external, scan_claude,
    scan_codex, scan_generic_json, scan_opencode,
};
use qaqh_config::secrets::SecretStore;
use qaqh_config::persistent::ConfigStore;

const CODEX_TOML: &str = r#"
model = "gpt-5"

[mcp_servers.context7]
command = "npx"
args = ["-y", "@upstash/context7-mcp"]
env = { CONTEXT7_API_KEY = "k-123" }

[mcp_servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
"#;

const CLAUDE_JSON: &str = r#"
{
  "mcpServers": {
    "deepwiki": { "type": "http", "url": "https://mcp.deepwiki.com/mcp", "headers": { "Authorization": "Bearer t-1" } },
    "playwright": { "command": "npx", "args": ["-y", "@playwright/mcp@latest"] }
  }
}
"#;

const OPENCODE_JSON: &str = r#"
{
  "mcp": {
    "context7": { "type": "remote", "url": "https://mcp.context7.com/mcp", "headers": { "Authorization": "Bearer t-9" } },
    "codegraph": { "type": "local", "command": ["codegraph", "serve", "--mcp"], "environment": { "CG_PORT": "17313" } },
    "off": { "type": "local", "command": ["never-run"], "enabled": false }
  }
}
"#;

fn write_opencode(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("opencode.json");
    std::fs::write(&path, OPENCODE_JSON).unwrap();
    path
}

fn user_paths(codex: std::path::PathBuf, claude: std::path::PathBuf) -> UserPaths {
    UserPaths {
        codex,
        claude,
        opencode: std::path::PathBuf::from("/nonexistent-opencode.json"),
    }
}

fn write_codex(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("codex-config.toml");
    std::fs::write(&path, CODEX_TOML).unwrap();
    path
}

fn write_claude(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("claude.json");
    std::fs::write(&path, CLAUDE_JSON).unwrap();
    path
}

fn base_cfg(import_external: bool) -> qaqh_config::config::McpConfig {
    qaqh_config::config::McpConfig {
        enabled: Some(true),
        idle_shutdown_secs: 300,
        servers: BTreeMap::from([(
            "local".to_owned(),
            qaqh_config::config::McpServerConfig {
                transport: qaqh_config::config::McpTransportKind::Stdio,
                command: "node".to_owned(),
                args: vec![],
                env: BTreeMap::new(),
                url: String::new(),
                headers: BTreeMap::new(),
                tools: None,
                resources_enabled: true,
                default_timeout_secs: 60,
                max_concurrent_calls: 1,
                cwd: String::new(),
                enabled: true,
                origin: qaqh_config::config::McpServerOrigin::Local,
            },
        )]),
        import_external,
        inject_resource_env_block: false,
    }
}

#[test]
fn scan_codex_parses_toml() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_codex(dir.path());
    let servers = scan_codex(&path);
    assert_eq!(servers.len(), 2);
    let context7 = servers.iter().find(|s| s.name == "context7").unwrap();
    assert_eq!(context7.command, "npx");
    assert_eq!(context7.args, vec!["-y", "@upstash/context7-mcp"]);
    assert_eq!(
        context7.env.get("CONTEXT7_API_KEY").map(String::as_str),
        Some("k-123")
    );
    assert_eq!(context7.source, ExternalSource::Codex);
}

#[test]
fn scan_claude_parses_stdio_and_http() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_claude(dir.path());
    let servers = scan_claude(&path, ExternalSource::ClaudeUser);
    assert_eq!(servers.len(), 2);
    let deepwiki = servers.iter().find(|s| s.name == "deepwiki").unwrap();
    assert_eq!(deepwiki.url, "https://mcp.deepwiki.com/mcp");
    assert_eq!(
        deepwiki.headers.get("Authorization").map(String::as_str),
        Some("Bearer t-1")
    );
    let playwright = servers.iter().find(|s| s.name == "playwright").unwrap();
    assert_eq!(playwright.command, "npx");
    assert_eq!(playwright.source, ExternalSource::ClaudeUser);
}

#[test]
fn scan_opencode_parses_local_and_remote() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_opencode(dir.path());
    let servers = scan_opencode(&path);

    assert_eq!(servers.len(), 2);

    let context7 = servers.iter().find(|s| s.name == "context7").unwrap();
    assert_eq!(context7.url, "https://mcp.context7.com/mcp");
    assert_eq!(
        context7.headers.get("Authorization").map(String::as_str),
        Some("Bearer t-9")
    );
    assert_eq!(context7.source, ExternalSource::Opencode);

    let codegraph = servers.iter().find(|s| s.name == "codegraph").unwrap();
    assert_eq!(codegraph.command, "codegraph");
    assert_eq!(codegraph.args, vec!["serve", "--mcp"]);
    assert_eq!(
        codegraph.env.get("CG_PORT").map(String::as_str),
        Some("17313")
    );
}

#[test]
fn scan_opencode_missing_file_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let servers = scan_opencode(&dir.path().join("not-exist.json"));
    assert!(servers.is_empty(), "缺文件 → 空结果不报错");
}

#[test]
fn scan_claude_accepts_streamable_http_and_url_only_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claude-new.json");
    std::fs::write(
        &path,
        r#"{
          "mcpServers": {
            "modern": { "type": "streamable-http", "url": "https://m.example/mcp", "headers": { "Authorization": "Bearer x" } },
            "noType": { "url": "https://n.example/mcp" },
            "broken": { "type": "stdio" }
          }
        }"#,
    )
    .unwrap();
    let servers = scan_claude(&path, ExternalSource::ClaudeUser);
    assert_eq!(servers.len(), 2, "缺 url/command 的条目跳过但不再静默丢弃");
    let modern = servers.iter().find(|s| s.name == "modern").unwrap();
    assert_eq!(modern.url, "https://m.example/mcp");
    assert_eq!(
        modern.headers.get("Authorization").map(String::as_str),
        Some("Bearer x")
    );
    assert_eq!(
        servers.iter().find(|s| s.name == "noType").unwrap().url,
        "https://n.example/mcp"
    );
}

#[test]
fn scan_codex_accepts_url_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codex-remote.toml");
    std::fs::write(
        &path,
        r#"
[mcp_servers.remote]
url = "https://r.example/mcp"

[mcp_servers.remote_auth]
url = "https://a.example/mcp"
[mcp_servers.remote_auth.headers]
Authorization = "Bearer t"
"#,
    )
    .unwrap();
    let servers = scan_codex(&path);
    assert_eq!(servers.len(), 2);
    assert_eq!(
        servers.iter().find(|s| s.name == "remote").unwrap().url,
        "https://r.example/mcp"
    );
    assert_eq!(
        servers
            .iter()
            .find(|s| s.name == "remote_auth")
            .unwrap()
            .headers
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer t")
    );
}

#[test]
fn scan_generic_json_accepts_context_servers() {

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zed-context.json");
    std::fs::write(
        &path,
        r#"{
          "context_servers": {
            "local": { "command": ["codegraph", "serve", "--mcp"], "environment": { "CG_PORT": "17313" } },
            "remote": { "url": "https://r.example/mcp", "headers": { "Authorization": "Bearer z" } }
          }
        }"#,
    )
    .unwrap();
    let servers = scan_generic_json(&path, ExternalSource::Generic);
    assert_eq!(servers.len(), 2);
    let local = servers.iter().find(|s| s.name == "local").unwrap();
    assert_eq!(local.command, "codegraph");
    assert_eq!(local.args, vec!["serve", "--mcp"]);
    assert_eq!(local.env.get("CG_PORT").map(String::as_str), Some("17313"));
    let remote = servers.iter().find(|s| s.name == "remote").unwrap();
    assert_eq!(remote.url, "https://r.example/mcp");
    assert_eq!(
        remote.headers.get("Authorization").map(String::as_str),
        Some("Bearer z")
    );
}

#[test]
fn merge_external_merges_opencode_source() {
    let dir = tempfile::tempdir().unwrap();
    let codex = write_codex(dir.path());
    let claude = write_claude(dir.path());
    let opencode = write_opencode(dir.path());
    let mut cfg = base_cfg(true);
    let paths = UserPaths {
        codex,
        claude,
        opencode,
    };
    let report = merge_external(&mut cfg, &paths).expect("import_external=true → Some");
    let names: Vec<&str> = cfg.servers.keys().map(String::as_str).collect();
    assert!(names.contains(&"ext-opencode-context7"), "{names:?}");
    assert!(names.contains(&"ext-opencode-codegraph"), "{names:?}");
    assert!(
        !names.iter().any(|n| n.contains("off")),
        "enabled:false 不合并：{names:?}"
    );
    assert!(
        report.merged.iter().any(|n| n == "ext-opencode-codegraph"),
        "报告含 opencode 条目：{report:?}"
    );

    assert!(matches!(
        cfg.servers.get("ext-opencode-codegraph").unwrap().transport,
        qaqh_config::config::McpTransportKind::Stdio
    ));
    assert!(matches!(
        cfg.servers.get("ext-opencode-context7").unwrap().transport,
        qaqh_config::config::McpTransportKind::Http
    ));
}

#[test]
fn merge_external_prefixes_and_avoids_collisions() {
    let dir = tempfile::tempdir().unwrap();
    let codex = write_codex(dir.path());
    let claude = write_claude(dir.path());
    let mut cfg = base_cfg(true);

    cfg.servers.insert(
        "ext-codex-context7".to_owned(),
        cfg.servers.get("local").unwrap().clone(),
    );

    let report =
        merge_external(&mut cfg, &user_paths(codex, claude)).expect("import_external=true → Some");
    let names: Vec<&str> = cfg.servers.keys().map(String::as_str).collect();
    assert!(names.contains(&"ext-codex-filesystem"), "{names:?}");
    assert!(names.contains(&"ext-claude-deepwiki"), "{names:?}");
    assert!(names.contains(&"ext-claude-playwright"), "{names:?}");
    assert_eq!(
        report.skipped_collisions,
        vec!["ext-codex-context7"],
        "碰撞：本地优先（D4 手写面权威）"
    );

    assert!(cfg.servers.contains_key("local"));

    assert!(matches!(
        cfg.servers.get("ext-claude-deepwiki").unwrap().transport,
        qaqh_config::config::McpTransportKind::Http
    ));
}

#[test]
fn merge_external_respects_switch() {
    let dir = tempfile::tempdir().unwrap();
    let codex = write_codex(dir.path());
    let claude = write_claude(dir.path());
    let mut cfg = base_cfg(false);
    let report = merge_external(&mut cfg, &user_paths(codex, claude));
    assert_eq!(report, None, "import_external=false → None（不扫描）");
    assert_eq!(cfg.servers.len(), 1, "未合并");
}

#[test]
fn merge_external_missing_files_are_empty() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = base_cfg(true);
    let missing = dir.path().join("not-exist.toml");
    let paths = UserPaths {
        codex: missing.clone(),
        claude: missing.clone(),
        opencode: missing,
    };
    let report = merge_external(&mut cfg, &paths).expect("开关开 → Some");
    assert_eq!(
        report.merged,
        Vec::<String>::new(),
        "缺文件 → 空合并，不报错"
    );
}

#[test]
fn external_only_servers_auto_enable_gate() {
    let dir = tempfile::tempdir().unwrap();
    let paths = UserPaths {
        codex: write_codex(dir.path()),
        claude: dir.path().join("missing-claude.json"),
        opencode: dir.path().join("missing-opencode.json"),
    };

    let mut cfg = qaqh_config::config::McpConfig::default();
    assert!(!cfg.effective_enabled(), "零配置仍关");

    let report = merge_external(&mut cfg, &paths).expect("import_external 默认开 → Some");
    assert!(!report.merged.is_empty(), "外部 server 确实并入");
    assert!(
        cfg.effective_enabled(),
        "有 server（含外部导入）即开 —— 总闸不得在合并前算死"
    );

    cfg.enabled = Some(false);
    assert!(
        !cfg.effective_enabled(),
        "用户显式 [mcp].enabled=false 仍然生效"
    );
}

fn sample_external() -> ExternalServer {
    ExternalServer {
        name: "context7".to_owned(),
        command: "npx".to_owned(),
        args: vec!["-y".to_owned(), "@upstash/context7-mcp".to_owned()],
        env: BTreeMap::from([("Context7_API_Key".to_owned(), "secret-value-1".to_owned())]),
        url: String::new(),
        headers: BTreeMap::new(),
        source: ExternalSource::Codex,
        enabled: true,
    }
}

#[test]
fn import_writes_config_and_secretizes_env() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::new(dir.path().join("config.toml"));
    let secrets = SecretStore::new(dir.path().join("secrets.toml"));
    let mut cfg = base_cfg(true);

    let all = |_: &ExternalServer| true;
    let report = import_servers(&[sample_external()], &all, &mut cfg, &secrets).expect("import ok");
    assert_eq!(report.imported, vec!["context7"]);

    let server = cfg.servers.get("context7").expect("imported");
    let env_value = server.env.get("Context7_API_Key").expect("key preserved");
    assert_eq!(
        env_value, "${secret:mcp-context7-context7_api_key}",
        "{env_value}"
    );
    assert!(
        !serde_json::to_string(&cfg)
            .unwrap()
            .contains("secret-value-1")
    );

    assert_eq!(
        secrets.load_mcp("mcp-context7-context7_api_key").as_deref(),
        Some("secret-value-1")
    );
    let _ = store;
}

#[test]
fn import_skips_existing_and_respects_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = SecretStore::new(dir.path().join("secrets.toml"));
    let mut cfg = base_cfg(true);

    let reject_all = |_: &ExternalServer| false;
    let report = import_servers(&[sample_external()], &reject_all, &mut cfg, &secrets).unwrap();
    assert_eq!(report.rejected, vec!["context7"], "审批拒绝");
    assert!(!cfg.servers.contains_key("context7"));

    let approve_all = |_: &ExternalServer| true;
    let _ = import_servers(&[sample_external()], &approve_all, &mut cfg, &secrets).unwrap();
    let report = import_servers(&[sample_external()], &approve_all, &mut cfg, &secrets).unwrap();
    assert_eq!(report.skipped_existing, vec!["context7"]);
    assert!(report.imported.is_empty());
}

#[test]
fn merge_scan_never_touches_project_level() {

    let paths = mcp_import::default_user_paths();
    assert!(paths.codex.ends_with(".codex/config.toml"));
    assert!(paths.claude.ends_with(".claude.json"));
    assert!(paths.opencode.ends_with(".config/opencode/opencode.json"));
}
