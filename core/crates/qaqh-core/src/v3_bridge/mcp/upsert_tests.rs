#![allow(clippy::unwrap_used)]

use qaqh_config::secrets::SecretStore;
use qaqh_protocol::{
    McpSecretEntry, McpSecretInput, McpServerUpsert, McpTransportView,
};

use super::*;

fn server_with_secret(name: &str, secret: &str) -> McpServerUpsert {
    McpServerUpsert {
        name: name.to_owned(),
        transport: McpTransportView::Http,
        command: String::new(),
        args: Vec::new(),
        cwd: String::new(),
        env: Vec::new(),
        url: "https://mcp.example.invalid/mcp".to_owned(),
        headers: vec![McpSecretEntry {
            key: "Authorization".to_owned(),
            value: McpSecretInput::SecretPlaintext(format!("Bearer {secret}")),
        }],
        tools: Some(Vec::new()),
        default_timeout_secs: 30,
        max_concurrent_calls: 2,
        enabled: true,
    }
}

#[test]
fn mcp_upsert_writes_secret_store_without_plaintext_in_config() {
    let data = tempfile::tempdir().unwrap();
    let _guard = qaqh_config_schema::platform::push_data_root(data.path()).unwrap();
    let secret = "sk-live-upsert-9d1f";
    let upsert = server_with_secret("docs", secret);

    let (config, stored) = apply_upsert(&upsert).expect("upsert must succeed");

    let config_text = std::fs::read_to_string(
        qaqh_config_schema::platform::config_path(),
    )
    .expect("config.toml must exist");
    assert!(
        !config_text.contains(secret),
        "明文密钥严禁落盘:\n{config_text}"
    );
    assert!(
        config_text.contains("${secret:mcp-docs-authorization}"),
        "配置内只允许 secret 占位符:\n{config_text}"
    );

    let secrets = SecretStore::default_location();
    assert!(
        secrets.has_mcp("mcp-docs-authorization"),
        "密钥必须写入 SecretStore"
    );
    assert_eq!(
        secrets.load_mcp("mcp-docs-authorization").as_deref(),
        Some(format!("Bearer {secret}").as_str())
    );

    assert!(stored.headers.contains_key("Authorization"));
    assert_eq!(config.mcp.servers.len(), 1);

    let manager = qaqh_mcp::McpManager::new(config.mcp.clone());
    let view = view_of(&manager, "docs", &stored);
    assert_eq!(view.header_keys, vec!["Authorization".to_string()]);
    assert!(
        !format!("{view:?}").contains(secret),
        "ListStatus 视图不得回传明文密钥: {view:?}"
    );
    assert_eq!(view.tools, Some(Vec::new()));
    assert_eq!(view.state, qaqh_protocol::McpConnState::Idle);
    assert!(view.enabled);
    assert_eq!(view.origin, "local");
}

#[test]
fn upsert_rejects_keep_secret_ref_to_unregistered_secret() {
    let data = tempfile::tempdir().unwrap();
    let _guard = qaqh_config_schema::platform::push_data_root(data.path()).unwrap();
    let mut upsert = server_with_secret("docs", "sk-whatever");
    upsert.headers = vec![McpSecretEntry {
        key: "Authorization".to_owned(),
        value: McpSecretInput::KeepSecretRef("${secret:mcp-docs-missing}".to_owned()),
    }];
    let error = apply_upsert(&upsert).expect_err("unregistered ref must fail closed");
    assert!(
        format!("{error:?}").contains("未注册"),
        "{error:?}"
    );
    assert!(
        !qaqh_config_schema::platform::config_path().exists(),
        "校验失败不得写出 config.toml"
    );
}

#[test]
fn upsert_refuses_to_overwrite_plugin_managed_server() {
    let data = tempfile::tempdir().unwrap();
    let _guard = qaqh_config_schema::platform::push_data_root(data.path()).unwrap();
    let mut config = Config::default();
    let mut plugin_server = McpServerConfig::default();
    plugin_server.command = "plugin-bin".to_owned();
    plugin_server.origin = McpServerOrigin::Plugin {
        marketplace: "agents".to_owned(),
        plugin: "review".to_owned(),
    };
    config.mcp.servers.insert("shared".to_owned(), plugin_server);
    config
        .save_with(
            &ConfigStore::default_location(),
            &SecretStore::default_location(),
        )
        .expect("seed config");

    let mut upsert = server_with_secret("shared", "sk-x");
    upsert.transport = McpTransportView::Stdio;
    upsert.command = "hijack".to_owned();
    upsert.url = String::new();
    upsert.headers = Vec::new();
    apply_upsert(&upsert).expect_err("plugin-managed server must not be overwritten");

    let reloaded = Config::load().expect("reload");
    assert_eq!(
        reloaded.mcp.servers.get("shared").unwrap().command,
        "plugin-bin"
    );
}