#![allow(clippy::unwrap_used)]

use qaqh_config::config::{McpServerConfig, McpServerOrigin};
use qaqh_config::profile::{ConfigPatch, McpPatch};
use qaqh_config::secrets::SecretStore;
use qaqh_config::{Config, ConfigStore};

fn temp_store(tag: &str) -> (tempfile::TempDir, ConfigStore, SecretStore) {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = ConfigStore::new(dir.path().join(format!("{tag}-config.toml")));
    let secrets = SecretStore::new(dir.path().join(format!("{tag}-secrets.toml")));
    (dir, store, secrets)
}

fn load_toml(tag: &str, content: &str) -> Config {
    let (dir, store, secrets) = temp_store(tag);
    std::fs::write(store.path(), content).expect("write config");
    let cfg = Config::load_from_paths_with(store, secrets).expect("config should load");
    drop(dir);
    cfg
}

#[test]
fn origin_tag_round_trips_and_rejects_malformed_tags() {
    let cases = [
        (McpServerOrigin::Local, "local"),
        (
            McpServerOrigin::External {
                source: "codex".to_owned(),
            },
            "external:codex",
        ),
        (
            McpServerOrigin::Plugin {
                marketplace: "agents".to_owned(),
                plugin: "review".to_owned(),
            },
            "plugin:agents:review",
        ),
    ];
    for (origin, tag) in cases {
        assert_eq!(origin.tag(), tag);
        assert_eq!(McpServerOrigin::parse(tag).unwrap(), origin);
    }
    assert_eq!(McpServerOrigin::parse("").unwrap(), McpServerOrigin::Local);
    assert_eq!(
        McpServerOrigin::parse("  local  ").unwrap(),
        McpServerOrigin::Local
    );

    for bad in [
        "bogus",
        "external",
        "external:",
        "external:codex:extra",
        "plugin:agents",
        "plugin::review",
        "plugin:agents:review:extra",
    ] {
        assert!(
            McpServerOrigin::parse(bad).is_err(),
            "malformed origin tag {bad:?} must fail closed"
        );
    }
}

#[test]
fn server_enabled_defaults_true_and_explicit_false_is_honored() {
    let cfg = load_toml(
        "enabled-default",
        r#"
[mcp]
idle_shutdown_secs = 60

[mcp.servers.alpha]
command = "alpha-bin"

[mcp.servers.beta]
command = "beta-bin"
enabled = false
"#,
    );
    let alpha = cfg.mcp.servers.get("alpha").expect("alpha");
    assert!(alpha.enabled, "缺省 enabled 必须为 true（无迁移脚本）");
    assert_eq!(alpha.origin, McpServerOrigin::Local);
    let beta = cfg.mcp.servers.get("beta").expect("beta");
    assert!(!beta.enabled);

    assert!(
        cfg.mcp.effective_enabled(),
        "全局 enabled 缺省时，只要还有启用中的 server 就必须为 true"
    );

    let all_off = load_toml(
        "enabled-all-off",
        r#"
[mcp]

[mcp.servers.alpha]
command = "alpha-bin"
enabled = false
"#,
    );
    assert!(
        !all_off.mcp.effective_enabled(),
        "全部 server 显式停用且全局缺省时不得再算作启用（否则空工具面占 Token）"
    );
    assert!(all_off.mcp.any_server_enabled() == false);

    let forced_on = load_toml(
        "enabled-forced-on",
        r#"
[mcp]
enabled = true

[mcp.servers.alpha]
command = "alpha-bin"
enabled = false
"#,
    );
    assert!(
        forced_on.mcp.effective_enabled(),
        "全局显式 true 优先于单服 enabled=false"
    );
}

#[test]
fn empty_tools_allowlist_is_deny_all_not_allow_all() {
    let cfg = load_toml(
        "tools-empty",
        r#"
[mcp]
enabled = true

[mcp.servers.locked]
command = "locked-bin"
tools = []
"#,
    );
    assert_eq!(
        cfg.mcp.servers.get("locked").expect("locked").tools,
        Some(Vec::new()),
        "空白名单必须保留为 Some([])（= 一律拒绝），严禁折叠成 None（= 放行全部）"
    );
}

#[test]
fn save_and_reload_preserve_enabled_origin_and_zero_idle() {
    let (dir, store, secrets) = temp_store("roundtrip");
    let mut cfg = Config::default();
    cfg.mcp.enabled = Some(true);
    cfg.mcp.idle_shutdown_secs = 0;
    let mut server = McpServerConfig::default();
    server.command = "node".to_owned();
    server.enabled = false;
    server.origin = McpServerOrigin::Plugin {
        marketplace: "agents".to_owned(),
        plugin: "review".to_owned(),
    };
    let expected_origin = server.origin.clone();
    cfg.mcp.servers.insert("ctx".to_owned(), server);

    cfg.save_with(&store, &secrets).expect("save");

    let text = std::fs::read_to_string(store.path()).expect("read back");
    assert!(
        text.contains("origin = \"plugin:agents:review\""),
        "origin 必须落盘以便重启后来源标签不丢失: {text}"
    );
    assert!(
        text.contains("enabled = false"),
        "单服停用状态必须落盘: {text}"
    );
    assert!(
        text.contains("idle_shutdown_secs = 0"),
        "idle_shutdown_secs=0（永不回收）必须保留，不能被折叠成缺省 300: {text}"
    );

    let loaded = Config::load_from_paths_with(store, secrets).expect("reload");
    let reloaded = loaded.mcp.servers.get("ctx").expect("ctx");
    assert!(!reloaded.enabled);
    assert_eq!(reloaded.origin, expected_origin);
    assert_eq!(loaded.mcp.idle_shutdown_secs, 0);
    drop(dir);
}

#[test]
fn mcp_patch_maps_to_runtime_config_and_rejects_ambiguity() {
    let mut cfg = Config::default();
    cfg.mcp.enabled = Some(false);

    let auto = ConfigPatch {
        mcp: Some(McpPatch {
            auto_mode: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    };
    qaqh_config::dto::apply_patch(&mut cfg, &auto).expect("auto mode applies");
    assert_eq!(cfg.mcp.enabled, None, "autoMode=true 必须清空显式开关");

    let explicit = ConfigPatch {
        mcp: Some(McpPatch {
            enabled: Some(true),
            import_external: Some(false),
            idle_shutdown_secs: Some(86_400),
            auto_mode: None,
        }),
        ..Default::default()
    };
    qaqh_config::dto::apply_patch(&mut cfg, &explicit).expect("explicit applies");
    assert_eq!(cfg.mcp.enabled, Some(true));
    assert!(!cfg.mcp.import_external);
    assert_eq!(cfg.mcp.idle_shutdown_secs, 86_400);

    let mut target = Config::default();
    target.mcp.idle_shutdown_secs = 300;

    let ambiguous = ConfigPatch {
        mcp: Some(McpPatch {
            auto_mode: Some(true),
            enabled: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        qaqh_config::dto::apply_patch(&mut target, &ambiguous).is_err(),
        "autoMode 与 enabled 同时给出属于歧义，必须拒绝"
    );

    let meaningless_auto = ConfigPatch {
        mcp: Some(McpPatch {
            auto_mode: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        qaqh_config::dto::apply_patch(&mut target, &meaningless_auto).is_err(),
        "autoMode=false 无定义语义，必须拒绝而不是静默忽略"
    );

    let too_long = ConfigPatch {
        mcp: Some(McpPatch {
            idle_shutdown_secs: Some(86_401),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        qaqh_config::dto::apply_patch(&mut target, &too_long).is_err(),
        "idleShutdownSecs 上限 86400"
    );

    assert_eq!(
        target.mcp.idle_shutdown_secs, 300,
        "校验失败不得留下半截写入"
    );
    assert_eq!(target.mcp.enabled, None);
}
