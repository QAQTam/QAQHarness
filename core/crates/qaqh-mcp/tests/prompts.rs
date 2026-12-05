
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::McpManager;
use qaqh_mcp::connection::{ConnectFactory, LifecycleSettings};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    GetPromptRequestParams, GetPromptResponse, GetPromptResult, ListPromptsResult,
    PaginatedRequestParams, Prompt, PromptMessage, ProtocolVersion, Role, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, RequestContext, ServiceExt};

struct PromptServer;

impl ServerHandler for PromptServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_prompts().build();
        info.server_info.name = "prompts-mock".into();
        info.server_info.version = "0.1.0".into();
        info
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, rmcp::ErrorData> {
        Ok(ListPromptsResult::with_all_items(vec![
            Prompt::new("greet", Some("greet someone by name"), Some(vec![])),
            Prompt::new("slow_prompt", Some("slow prompt (inflight guard)"), None),
            Prompt::new("hang", Some("never answers (timeout probe)"), None),
        ]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, rmcp::ErrorData> {
        match request.name.as_str() {

            "slow_prompt" => {
                tokio::time::sleep(Duration::from_secs(3)).await;
                return Ok(
                    GetPromptResult::new(vec![PromptMessage::new_text(
                        Role::User,
                        "slow prompt done",
                    )])
                    .into(),
                );
            }

            "hang" => {
                std::future::pending::<()>().await;
                unreachable!();
            }
            _ => {}
        }
        let who = request
            .arguments
            .as_ref()
            .and_then(|args| args.get("who"))
            .and_then(|v| v.as_str())
            .unwrap_or("world");
        Ok(GetPromptResult::new(vec![
            PromptMessage::new_text(Role::User, format!("say hello to {who}")),
            PromptMessage::new_text(Role::Assistant, format!("hello, {who}!")),
        ])
        .into())
    }
}

fn mock_factory() -> ConnectFactory {
    Arc::new(move |name, _cfg| {
        let name = name.to_owned();
        Box::pin(async move {
            let (client_half, server_half) = tokio::io::duplex(64 * 1024);
            let (c_read, c_write) = tokio::io::split(client_half);
            let (s_read, s_write) = tokio::io::split(server_half);
            let server_task = tokio::spawn(async move {
                let service = PromptServer
                    .serve((s_read, s_write))
                    .await
                    .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                        format!("mock server init failed: {e}").into()
                    })?;
                service.waiting().await.map_err(
                    |e| -> Box<dyn std::error::Error + Send + Sync> {
                        format!("mock server wait failed: {e}").into()
                    },
                )?;
                Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
            });

            drop(server_task);
            let lifecycle = ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: Some(ProtocolVersion::V_2025_11_25),
            };
            let receiver = qaqh_mcp::adapter::NotifyBridge { name };
            let service = receiver
                .serve_with_lifecycle((c_read, c_write), lifecycle)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                    e.to_string().into()
                })?;
            Ok(service)
        })
    })
}

fn server_cfg() -> McpServerConfig {
    McpServerConfig {
        transport: McpTransportKind::Stdio,
        command: "unused-by-mock".to_owned(),
        args: vec![],
        env: BTreeMap::new(),
        url: String::new(),
        headers: BTreeMap::new(),
        tools: None,
        resources_enabled: false,
        default_timeout_secs: 60,
        max_concurrent_calls: 4,
        cwd: String::new(),
        enabled: true,
        origin: qaqh_config::config::McpServerOrigin::Local,
    }
}

fn make_manager_named(server: Option<&str>) -> Arc<McpManager> {
    let names = server.map(|name| vec![name.to_owned()]).unwrap_or_default();
    let servers: BTreeMap<_, _> = names.into_iter().map(|name| (name, server_cfg())).collect();
    let cfg = McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: 0,
        servers,
    };
    let settings = LifecycleSettings {
        connect_timeout: Duration::from_millis(500),
        reconnect_cooldown: Duration::from_millis(300),
        close_timeout: Duration::from_secs(2),
        idle_tick: Duration::from_millis(50),
        stderr_grace: Duration::from_millis(50),
    };
    McpManager::with_connect_factory(cfg, settings, mock_factory())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_prompt_holds_the_inflight_guard() {
    let manager = make_manager_named(Some("alpha"));
    let conn = manager.get_or_connect("alpha").await.expect("connect");
    conn.arm_idle_reclaim_for_tests(Duration::ZERO);

    let (tx, rx) = tokio::sync::oneshot::channel();
    let conn_task = Arc::clone(&conn);
    tokio::spawn(async move {
        let outcome = conn_task
            .get_prompt("slow_prompt", None, Duration::from_secs(5))
            .await;
        let _ = tx.send(outcome.is_ok());
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut observed: u64 = 0;
    while Instant::now() < deadline {
        if let qaqh_mcp::ConnStatus::Connected { inflight } = conn.status() {
            observed = observed.max(inflight);
            if inflight > 0 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        observed > 0,
        "prompts/get must hold the in-flight guard (E-2: inflight blocks idle reclaim); \
         observed inflight = {observed}"
    );

    let _ = rx.await;
    assert!(
        matches!(conn.status(), qaqh_mcp::ConnStatus::Connected { .. }),
        "connection must survive a prompt call: {:?}",
        conn.status()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_prompt_times_out_and_frees_the_service_lock() {
    let manager = make_manager_named(Some("alpha"));
    let conn = manager.get_or_connect("alpha").await.expect("connect");
    let timeout = Duration::from_millis(250);

    let started = Instant::now();
    let result = conn.get_prompt("hang", None, timeout).await;
    let elapsed = started.elapsed();
    let error = result.expect_err("hung prompt must not succeed");
    assert_eq!(error.kind.code(), "mcp_timeout", "{error:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "timeout must release the call well before the server finishes: {elapsed:?}"
    );

    let ok = conn.get_prompt("greet", None, timeout).await;
    assert!(
        ok.is_ok(),
        "service lock must be free after timeout: {ok:?}"
    );
}
