
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use qaqh_config::config::{McpConfig, McpTransportKind};
use qaqh_config::{Config, secrets::SecretStore};
use qaqh_config::persistent::{
    ConfigStore, PersistentConfig, PersistentMcpConfig, PersistentMcpServerConfig,
};

fn load_toml(tag: &str, content: &str) -> qaqh_config::ConfigResult<Config> {
    load_toml_with_secrets(tag, content, &[])
}

fn load_toml_with_secrets(
    tag: &str,
    content: &str,
    named: &[(&str, &str)],
) -> qaqh_config::ConfigResult<Config> {
    let dir = std::env::temp_dir().join(format!("qaqh-mcp-cfg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("config.toml");
    std::fs::write(&path, content).expect("write config");
    let store = ConfigStore::new(path);
    let secrets = SecretStore::new(dir.join("secrets.toml"));
    for (name, value) in named {
        secrets.set_mcp(name, value).expect("register named secret");
    }
    let result = Config::load_from_paths_with(store, secrets);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[test]
fn absent_section_defaults_to_disabled() {
    let cfg = load_toml("absent", "lang = \"zh-CN\"\n").expect("load 应成功");
    assert!(!cfg.mcp.effective_enabled(), "未配置 [mcp] → 默认关闭");
    assert!(cfg.mcp.servers.is_empty());
    assert_eq!(cfg.mcp.idle_shutdown_secs, 300, "默认 idle 300s");
    assert!(
        !cfg.mcp.inject_resource_env_block,
        "资源清单注入默认关闭（清单是环境能力，不是对话事实）"
    );
}

#[test]
fn resource_env_block_injection_is_opt_in() {
    let default = McpConfig::default();
    assert!(
        !default.inject_resource_env_block,
        "McpConfig::default() 必须关闭注入"
    );

    let toml_text = r#"
[mcp]
enabled = true
inject_resource_env_block = true

[mcp.servers.mock]
command = "mock"
"#;
    let cfg = load_toml("env-block-on", toml_text).expect("load 应成功");
    assert!(cfg.mcp.inject_resource_env_block, "显式 true 应生效");

    let toml_text = r#"
[mcp]
enabled = true

[mcp.servers.mock]
command = "mock"
"#;
    let cfg = load_toml("env-block-default", toml_text).expect("load 应成功");
    assert!(!cfg.mcp.inject_resource_env_block, "缺省即关闭");
}

#[test]
fn parses_stdio_and_http_servers_with_defaults() {
    let toml_text = r#"
[mcp]
enabled = true
idle_shutdown_secs = 120

[mcp.servers.context7]
command = "npx"
args = ["-y", "@upstash/context7-mcp"]
env = { CONTEXT7_API_KEY = "${secret:context7_key}" }
cwd = "/tmp/c7-work"

[mcp.servers.figma]
url = "https://mcp.figma.com/mcp"
headers = { Authorization = "Bearer test" }
tools = ["get_code"]
resources = false
default_timeout_secs = 120
max_concurrent_calls = 2
"#;
    let cfg = load_toml_with_secrets("parse", toml_text, &[("context7_key", "sk-test-1234")])
        .expect("load 应成功");
    assert!(cfg.mcp.effective_enabled());
    assert_eq!(cfg.mcp.idle_shutdown_secs, 120);
    assert_eq!(cfg.mcp.servers.len(), 2, "两个 server 都应解析");

    let c7 = cfg.mcp.servers.get("context7").expect("context7 存在");
    assert!(matches!(c7.transport, McpTransportKind::Stdio));
    assert_eq!(c7.command, "npx");
    assert_eq!(c7.args, vec!["-y", "@upstash/context7-mcp"]);
    assert_eq!(
        c7.env.get("CONTEXT7_API_KEY").map(String::as_str),
        Some("${secret:context7_key}"),
        "env 原样保存，secret 占位符不求值"
    );

    assert!(c7.resources_enabled);
    assert_eq!(c7.default_timeout_secs, 60);
    assert_eq!(c7.max_concurrent_calls, 1);
    assert!(c7.tools.is_none());
    assert_eq!(c7.cwd, "/tmp/c7-work", "cwd 原样入库");

    let figma = cfg.mcp.servers.get("figma").expect("figma 存在");
    assert!(matches!(figma.transport, McpTransportKind::Http));
    assert_eq!(figma.url, "https://mcp.figma.com/mcp");
    assert_eq!(figma.tools, Some(vec!["get_code".to_owned()]));
    assert!(!figma.resources_enabled, "显式关闭 resources");
    assert_eq!(figma.default_timeout_secs, 120);
    assert_eq!(figma.max_concurrent_calls, 2);
    assert!(figma.cwd.is_empty(), "未配 cwd → 空（继承 daemon cwd）");
}

#[test]
fn rejects_illegal_server_name() {
    let err = load_toml("badname", "[mcp.servers.Context7]\ncommand = \"npx\"\n")
        .expect_err("大写字母应被拒绝");
    assert!(err.to_string().contains("非法字符"), "实际错误: {err}");
}

#[test]
fn rejects_missing_transport() {
    let err = load_toml("notransport", "[mcp.servers.x1]\nargs = [\"-y\"]\n")
        .expect_err("缺 command 且缺 url 应被拒绝");
    assert!(
        err.to_string().contains("缺少 transport"),
        "实际错误: {err}"
    );
}

#[test]
fn rejects_conflicting_command_and_url() {
    let err = load_toml(
        "conflict",
        "[mcp.servers.x1]\ncommand = \"npx\"\nurl = \"https://mcp.example.com\"\n",
    )
    .expect_err("command 与 url 同时出现应被拒绝");
    assert!(err.to_string().contains("互斥"), "实际错误: {err}");
}

#[test]
fn rejects_bad_url_scheme() {
    let err = load_toml(
        "badscheme",
        "[mcp.servers.x1]\nurl = \"ftp://mcp.example.com\"\n",
    )
    .expect_err("非 http(s) url 应被拒绝");
    assert!(
        err.to_string().contains("http:// 或 https://"),
        "实际错误: {err}"
    );
}

#[test]
fn rejects_timeout_out_of_range() {
    let err = load_toml(
        "badtimeout",
        "[mcp.servers.x1]\ncommand = \"npx\"\ndefault_timeout_secs = 0\n",
    )
    .expect_err("timeout=0 应被拒绝");
    assert!(err.to_string().contains("1..=3600"), "实际错误: {err}");
}

#[test]
fn rejects_concurrency_out_of_range() {

    let err = load_toml(
        "badconc",
        "[mcp.servers.x1]\ncommand = \"npx\"\nmax_concurrent_calls = 64\n",
    )
    .expect_err("并发 64 应被拒绝（新上限 16）");
    assert!(err.to_string().contains("1..=16"), "实际错误: {err}");
}

#[test]
fn mcp_concurrency_ceiling_16() {
    let cfg = load_toml(
        "concurrency16",
        "[mcp.servers.x1]\ncommand = \"npx\"\nmax_concurrent_calls = 16\n",
    )
    .expect("并发 16 是上限内的合法值");
    assert_eq!(cfg.mcp.servers.get("x1").unwrap().max_concurrent_calls, 16);

    let err = load_toml(
        "concurrency17",
        "[mcp.servers.x1]\ncommand = \"npx\"\nmax_concurrent_calls = 17\n",
    )
    .expect_err("并发 17 必须被拒绝（上限 16）");
    assert!(err.to_string().contains("1..=16"), "实际错误: {err}");
}

#[test]
fn persistent_roundtrip_keeps_mcp_section() {
    let dir = std::env::temp_dir().join(format!("qaqh-mcp-cfg-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("config.toml");

    let mut servers = HashMap::new();
    servers.insert(
        "ctx7".to_owned(),
        PersistentMcpServerConfig {
            command: Some("npx".to_owned()),
            args: Some(vec!["-y".to_owned(), "@upstash/context7-mcp".to_owned()]),
            ..Default::default()
        },
    );
    let pc = PersistentConfig {
        mcp: Some(PersistentMcpConfig {
            import_external: None,
            enabled: Some(true),
            idle_shutdown_secs: Some(120),
            inject_resource_env_block: Some(true),
            servers: Some(servers),
        }),
        ..Default::default()
    };

    let store = ConfigStore::new(path.clone());
    assert!(store.save(&pc), "save 应成功");

    let loaded = store
        .load()
        .expect("roundtrip 后应能读回")
        .expect("roundtrip 后应有配置");
    let mcp = loaded.mcp.expect("mcp 段应保留");
    assert_eq!(mcp.enabled, Some(true));
    assert_eq!(mcp.idle_shutdown_secs, Some(120));
    let servers = mcp.servers.expect("servers 应保留");
    let ctx7 = servers.get("ctx7").expect("ctx7 应保留");
    assert_eq!(ctx7.command.as_deref(), Some("npx"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn runtime_default_matches_design() {
    let d = McpConfig::default();
    assert_eq!(
        d.enabled, None,
        "默认 = 未显式声明（由 effective_enabled 推导）"
    );
    assert!(!d.effective_enabled());
    assert_eq!(d.idle_shutdown_secs, 300);
    assert!(d.servers.is_empty());
}
