
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::time::Duration;

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::McpManager;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_context7_real_server() {
    if std::env::var("QAQH_MCP_E2E").as_deref() != Ok("1") {
        eprintln!(
            "skip: QAQH_MCP_E2E=1 required (downloads @upstash/context7-mcp via npx; needs network)"
        );
        return;
    }

    let mut cfg = McpConfig {
        enabled: Some(true),
        idle_shutdown_secs: 0,
        servers: BTreeMap::new(),
        import_external: false,
        inject_resource_env_block: false,
    };
    cfg.servers.insert(
        "e2e".to_owned(),
        McpServerConfig {
            transport: McpTransportKind::Stdio,
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "@upstash/context7-mcp".to_owned()],
            env: BTreeMap::new(),
            url: String::new(),
            headers: BTreeMap::new(),
            tools: None,
            resources_enabled: true,
            default_timeout_secs: 120,
            max_concurrent_calls: 2,
            cwd: String::new(),
            enabled: true,
            origin: qaqh_config::config::McpServerOrigin::Local,
        },
    );
    let settings = qaqh_mcp::connection::LifecycleSettings {
        connect_timeout: Duration::from_secs(120),
        reconnect_cooldown: Duration::from_secs(5),
        close_timeout: Duration::from_secs(5),
        idle_tick: Duration::from_millis(100),
        stderr_grace: Duration::from_millis(50),
    };
    let manager = McpManager::with_settings(cfg, settings);

    manager
        .get_or_connect("e2e")
        .await
        .expect("npx @upstash/context7-mcp must connect");
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if manager
            .connection("e2e")
            .is_some_and(|conn| conn.cached_tools().is_some())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let conn = manager.connection("e2e").expect("connected");
    let tools = conn.cached_tools().expect("tools cached");
    assert!(!tools.is_empty(), "context7 must expose at least one tool");

    drop(manager);
}
