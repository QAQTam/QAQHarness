#![allow(clippy::unwrap_used)]

use std::path::Path;

use super::*;
use crate::marketplace::registry;

fn write(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn write_marketplace(root: &Path) {
    write(
        &root.join(".claude-plugin/marketplace.json"),
        r#"{
            "name": "claude-mp",
            "plugins": [
                { "name": "review-kit", "source": { "source": "local", "path": "./plugins/review-kit" },
                  "version": "1.0.0", "description": "review helpers" }
            ]
        }"#,
    );
    let plugin = root.join("plugins/review-kit");
    write(&plugin.join("skills/triage/SKILL.md"), "---\nname: triage\n---\nbody");
    write(
        &plugin.join("commands/explain.md"),
        "---\ndescription: explain a diff\n---\nbody",
    );
    write(
        &plugin.join(".mcp.json"),
        r#"{ "mcpServers": { "review": { "command": "node", "args": ["review.js"] } } }"#,
    );
    write(
        &plugin.join("hooks/hooks.json"),
        r#"{ "hooks": { "PreToolUse": [ { "matcher": "write" } ] } }"#,
    );
}

#[tokio::test(flavor = "current_thread")]
async fn marketplace_accepts_claude_manifest_and_toggles_plugin_atomically() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let market = tempfile::tempdir().unwrap();
    write_marketplace(market.path());
    let _guard = qaqh_config_schema::platform::push_data_root(data.path()).unwrap();

    registry::add(
        home.path(),
        "claude-mp",
        "",
        market.path().to_string_lossy().as_ref(),
    )
    .expect("claude manifest marketplace must register");

    let sources = list_sources(home.path()).expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].plugin_count, 1);
    assert!(sources[0].is_local);

    install(home.path(), "claude-mp", "review-kit", None).expect("install");
    let installed = installed_plugins(home.path()).expect("installed plugins");
    assert_eq!(installed.len(), 1, "{installed:?}");
    assert!(installed[0].enabled);
    assert_eq!(installed[0].contributions.skills, vec!["triage".to_string()]);
    assert_eq!(installed[0].contributions.commands, vec!["explain".to_string()]);
    assert_eq!(installed[0].contributions.mcp_servers, vec!["review".to_string()]);
    assert_eq!(installed[0].contributions.hooks, 1);

    let config = qaqh_config::Config::load().expect("config");
    assert!(
        config.mcp.servers.get("review").is_some_and(|s| s.enabled),
        "安装后插件贡献的 MCP server 必须存在且启用: {:?}",
        config.mcp.servers.keys().collect::<Vec<_>>()
    );

    toggle_plugin(home.path(), "claude-mp", "review-kit", false).expect("disable");
    let config = qaqh_config::Config::load().expect("config");
    assert!(
        !config.mcp.servers.get("review").unwrap().enabled,
        "关闭插件必须原子停用其托管的 MCP server"
    );
    assert!(!installed_plugins(home.path()).unwrap()[0].enabled);

    toggle_plugin(home.path(), "claude-mp", "review-kit", true).expect("enable");
    let config = qaqh_config::Config::load().expect("config");
    assert!(
        config.mcp.servers.get("review").unwrap().enabled,
        "重新开启插件必须恢复其 MCP server"
    );
    assert!(installed_plugins(home.path()).unwrap()[0].enabled);
}

#[test]
fn toggle_rejects_plugins_that_are_not_installed_here() {
    let home = tempfile::tempdir().unwrap();
    let error = toggle_plugin(home.path(), "claude-mp", "ghost", false).expect_err("must fail");
    assert!(
        format!("{error:?}").contains("not installed") || format!("{error:?}").contains("未安装"),
        "{error:?}"
    );
}