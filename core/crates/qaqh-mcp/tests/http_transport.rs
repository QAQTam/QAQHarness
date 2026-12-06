
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::{GatewayTransport, McpManager};
use qaqh_mcp::connection::{ConnectFactory, LifecycleSettings};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::StreamableHttpService;

#[derive(Clone, Default)]
struct HttpMockServer;

impl ServerHandler for HttpMockServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        info.server_info.name = "http-mock".into();
        info.server_info.version = "0.1.0".into();
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = Arc::new(
            serde_json::json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
            })
            .as_object()
            .cloned()
            .unwrap(),
        );
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "echo",
            "echo back",
            schema,
        )]))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, rmcp::ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("http://fixture/greeting", "greeting")
                .with_mime_type("text/plain")
                .with_description("greeting over http"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, rmcp::ErrorData> {
        Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
            vec![ResourceContents::text("hello over http", request.uri)],
        )))
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
        let text = request
            .arguments
            .as_ref()
            .and_then(|args| args.get("text"))
            .and_then(|v| v.as_str())
            .unwrap_or("(no text)");
        Ok(
            rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(format!(
                "echo: {text}"
            ))])
            .into(),
        )
    }
}

async fn spawn_http_mock() -> String {
    let service = StreamableHttpService::new(
        || Ok(HttpMockServer),
        Arc::new(LocalSessionManager::default()),
        Default::default(),
    );
    let app = axum::Router::new().fallback_service(service);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/mcp")
}

fn make_manager(url: Option<String>) -> Arc<McpManager> {
    let has_url = url.is_some();
    let servers = match url {
        Some(url) => BTreeMap::from([(
            "mock".to_owned(),
            McpServerConfig {
                transport: McpTransportKind::Http,
                command: String::new(),
                args: vec![],
                env: BTreeMap::new(),
                url,
                headers: BTreeMap::new(),
                tools: None,
                resources_enabled: true,
                default_timeout_secs: 60,
                max_concurrent_calls: 4,
                cwd: String::new(),
                enabled: true,
                origin: qaqh_config::config::McpServerOrigin::Local,
            },
        )]),
        None => BTreeMap::new(),
    };
    let cfg = McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: 0,
        servers,
    };
    let settings = LifecycleSettings {
        connect_timeout: Duration::from_secs(3),
        reconnect_cooldown: Duration::from_millis(300),
        close_timeout: Duration::from_secs(2),
        idle_tick: Duration::from_millis(50),
        stderr_grace: Duration::from_millis(50),
    };

    if has_url {
        McpManager::with_settings(cfg, settings)
    } else {
        let factory: ConnectFactory = Arc::new(|_name, _cfg| {
            Box::pin(async {
                Err::<RunningServicePlaceholder, _>(
                    "http path must not invoke stdio factory".to_owned().into(),
                )
            })
        });
        McpManager::with_connect_factory(cfg, settings, factory)
    }
}

async fn transport_call(
    manager: &Arc<McpManager>,
    tool: &str,
    args: serde_json::Value,
) -> qaqh_mcp::GwCallOutcome {
    let transport = qaqh_mcp::ManagerTransport {
        manager: Arc::clone(manager),
    };
    transport
        .call_tool(
            "mock".to_owned(),
            tool.to_owned(),
            args,
            Duration::from_secs(10),
            qaqh_tool_core::tool_api::CancellationToken::new(),
        )
        .await
        .expect("mock echo must round-trip")
}

async fn wait_caches(manager: &Arc<McpManager>, name: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if manager
            .connection(name)
            .is_some_and(|conn| conn.cached_tools().is_some() && conn.cached_resources().is_some())
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("caches never populated for {name}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_round_trip() {
    let url = spawn_http_mock().await;
    let manager = make_manager(Some(url));
    manager.get_or_connect("mock").await.expect("connect");
    wait_caches(&manager, "mock").await;

    let tools = manager
        .connection("mock")
        .and_then(|conn| conn.cached_tools())
        .expect("tool cache");
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names, vec!["echo"], "HTTP 路径与 stdio 共用目录缓存");

    let outcome = transport_call(
        &manager,
        "echo",
        serde_json::json!({ "text": "hi over http" }),
    )
    .await;
    assert!(!outcome.is_error, "echo over http: {}", outcome.text);
    assert!(outcome.text.contains("echo: hi over http"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_resource_read() {
    let url = spawn_http_mock().await;
    let manager = make_manager(Some(url));
    manager.get_or_connect("mock").await.expect("connect");
    wait_caches(&manager, "mock").await;

    let conn = manager.connection("mock").expect("connected");
    let listed = conn.cached_resources().expect("resource cache");
    assert!(
        listed.iter().any(|r| r.uri == "http://fixture/greeting"),
        "resources/list 缓存含 fixture 条目"
    );

    let result = conn
        .read_resource("http://fixture/greeting", Duration::from_secs(10))
        .await
        .expect("read_resource over http");
    let text = result
        .contents
        .iter()
        .filter_map(|c| match c {
            rmcp::model::ResourceContents::TextResourceContents { text, .. } => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("hello over http"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_url_required() {
    let _manager = make_manager(None);

    let manager = McpManager::with_settings(
        McpConfig {
            import_external: false,
            inject_resource_env_block: false,
            enabled: Some(true),
            idle_shutdown_secs: 0,
            servers: BTreeMap::from([(
                "mock".to_owned(),
                McpServerConfig {
                    transport: McpTransportKind::Http,
                    command: String::new(),
                    args: vec![],
                    env: BTreeMap::new(),
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    headers: BTreeMap::new(),
                    tools: None,
                    resources_enabled: true,
                    default_timeout_secs: 60,
                    cwd: String::new(),
                    enabled: true,
                    origin: qaqh_config::config::McpServerOrigin::Local,
                    max_concurrent_calls: 4,
                },
            )]),
        },
        LifecycleSettings {
            connect_timeout: Duration::from_millis(800),
            reconnect_cooldown: Duration::from_millis(200),
            close_timeout: Duration::from_secs(1),
            idle_tick: Duration::from_millis(50),
            stderr_grace: Duration::from_millis(50),
        },
    );
    let error = match manager.get_or_connect("mock").await {
        Ok(_conn) => panic!("unreachable url must not connect"),
        Err(error) => error,
    };
    assert!(
        matches!(
            error.kind,
            qaqh_mcp::McpErrorKind::ConnectFailed
                | qaqh_mcp::McpErrorKind::Timeout
                | qaqh_mcp::McpErrorKind::ConnectTimeout
        ),
        "连接期失败（非启动期拒绝）：{error}"
    );
}

type RunningServicePlaceholder =
    rmcp::service::RunningService<rmcp::RoleClient, qaqh_mcp::adapter::NotifyBridge>;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_socket_round_trip() {
    use qaqh_config::config::McpConfig;
    use qaqh_mcp::connection::LifecycleSettings;

    let dir = tempfile::tempdir().unwrap();
    let socket_path = dir.path().join("mock.sock");
    let service = StreamableHttpService::new(
        || Ok(HttpMockServer),
        Arc::new(LocalSessionManager::default()),
        Default::default(),
    );
    let app = axum::Router::new().fallback_service(service);
    let listener = tokio::net::UnixListener::bind(&socket_path).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let manager = McpManager::with_settings(
        McpConfig {
            enabled: Some(true),
            idle_shutdown_secs: 0,
            import_external: false,
            inject_resource_env_block: false,
            servers: BTreeMap::from([(
                "mock".to_owned(),
                McpServerConfig {
                    transport: McpTransportKind::Http,
                    command: String::new(),
                    args: vec![],
                    env: BTreeMap::new(),
                    url: format!("unix://{}", socket_path.display()),
                    headers: BTreeMap::new(),
                    tools: None,
                    resources_enabled: true,
                    cwd: String::new(),
                    enabled: true,
                    origin: qaqh_config::config::McpServerOrigin::Local,
                    default_timeout_secs: 60,
                    max_concurrent_calls: 4,
                },
            )]),
        },
        LifecycleSettings {
            connect_timeout: Duration::from_secs(3),
            reconnect_cooldown: Duration::from_millis(300),
            close_timeout: Duration::from_secs(2),
            idle_tick: Duration::from_millis(50),
            stderr_grace: Duration::from_millis(50),
        },
    );
    manager
        .get_or_connect("mock")
        .await
        .expect("unix socket connect");
    wait_caches(&manager, "mock").await;

    let outcome = transport_call(
        &manager,
        "echo",
        serde_json::json!({ "text": "hi over uds" }),
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.contains("echo: hi over uds"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unix_socket_missing_path_fails_connect() {
    use qaqh_config::config::McpConfig;
    use qaqh_mcp::connection::LifecycleSettings;

    let manager = McpManager::with_settings(
        McpConfig {
            enabled: Some(true),
            idle_shutdown_secs: 0,
            import_external: false,
            inject_resource_env_block: false,
            servers: BTreeMap::from([(
                "mock".to_owned(),
                McpServerConfig {
                    transport: McpTransportKind::Http,
                    command: String::new(),
                    args: vec![],
                    env: BTreeMap::new(),
                    url: "unix:///tmp/qaqh-mcp-nonexistent-socket.sock".to_owned(),
                    headers: BTreeMap::new(),
                    tools: None,
                    cwd: String::new(),
                    enabled: true,
                    origin: qaqh_config::config::McpServerOrigin::Local,
                    resources_enabled: true,
                    default_timeout_secs: 60,
                    max_concurrent_calls: 4,
                },
            )]),
        },
        LifecycleSettings {
            connect_timeout: Duration::from_millis(800),
            reconnect_cooldown: Duration::from_millis(200),
            close_timeout: Duration::from_secs(1),
            idle_tick: Duration::from_millis(50),
            stderr_grace: Duration::from_millis(50),
        },
    );
    let error = match manager.get_or_connect("mock").await {
        Ok(_) => panic!("missing socket path must fail"),
        Err(error) => error,
    };
    assert!(
        matches!(
            error.kind,
            qaqh_mcp::McpErrorKind::ConnectFailed | qaqh_mcp::McpErrorKind::Timeout
        ),
        "socket 不可达 → 连接期语义：{error}"
    );
}
