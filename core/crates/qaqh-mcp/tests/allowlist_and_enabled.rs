#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::connection::{ConnectFactory, LifecycleSettings};
use qaqh_mcp::error::McpErrorKind;
use qaqh_mcp::{GatewayTransport, ManagerTransport, McpCallArgs, McpCallTool, McpListArgs,
    McpListTool, McpManager};
use qaqh_tool_core::tool_api::{CancellationToken, ToolCallContext};
use qaqh_tool_core::v2::{ArtifactBlobStore, AsyncTool, InMemoryBlobStore, ToolArtifact};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams,
    ProtocolVersion, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, RequestContext, ServiceExt};
use serde_json::json;

#[derive(Clone)]
struct TwoToolServer {
    tools: Vec<&'static str>,
}

impl ServerHandler for TwoToolServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info.name = "allowlist-mock".into();
        info.server_info.version = "0.1.0".into();
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = json!({ "type": "object", "properties": {} });
        let tools = self
            .tools
            .iter()
            .map(|name| Tool::new(*name, "mock tool", Arc::new(schema.as_object().unwrap().clone())))
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let result = CallToolResult::success(vec![ContentBlock::text(format!(
            "called:{}",
            request.name
        ))]);
        Ok(result.into())
    }
}

fn mock_factory(tools: Vec<&'static str>) -> ConnectFactory {
    Arc::new(move |name, _cfg| {
        let name = name.to_owned();
        let tools = tools.clone();
        Box::pin(async move {
            let (client_half, server_half) = tokio::io::duplex(64 * 1024);
            let (c_read, c_write) = tokio::io::split(client_half);
            let (s_read, s_write) = tokio::io::split(server_half);
            tokio::spawn(async move {
                if let Ok(service) = (TwoToolServer { tools }).serve((s_read, s_write)).await {
                    let _ = service.waiting().await;
                }
            });
            let lifecycle = ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: Some(ProtocolVersion::V_2025_11_25),
            };
            let receiver = qaqh_mcp::adapter::NotifyBridge { name };
            let service = receiver
                .serve_with_lifecycle((c_read, c_write), lifecycle)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.to_string().into() })?;
            Ok(service)
        })
    })
}

fn fast_settings() -> LifecycleSettings {
    LifecycleSettings {
        connect_timeout: Duration::from_secs(2),
        reconnect_cooldown: Duration::from_millis(100),
        close_timeout: Duration::from_millis(500),
        idle_tick: Duration::from_millis(20),
        stderr_grace: Duration::from_millis(10),
    }
}

fn server_cfg(tools: Option<Vec<String>>, enabled: bool) -> McpServerConfig {
    McpServerConfig {
        transport: McpTransportKind::Stdio,
        command: "unused-by-mock".to_owned(),
        args: vec![],
        env: BTreeMap::new(),
        url: String::new(),
        headers: BTreeMap::new(),
        tools,
        resources_enabled: false,
        default_timeout_secs: 30,
        max_concurrent_calls: 1,
        cwd: String::new(),
        enabled,
        origin: qaqh_config::config::McpServerOrigin::Local,
    }
}

fn config_with(servers: BTreeMap<String, McpServerConfig>) -> McpConfig {
    McpConfig {
        enabled: None,
        idle_shutdown_secs: 0,
        servers,
        import_external: false,
        inject_resource_env_block: false,
    }
}

fn stub_context() -> Arc<ToolCallContext> {
    Arc::new(ToolCallContext {
        call_id: "call-allowlist".to_string(),
        session_id: "session-allowlist".to_string(),
        workspace_root: std::path::PathBuf::from("/tmp/qaqh-mcp-allowlist"),
        permission_level: qaqh_config::policy::PermissionLevel::WorkspaceWrite,
        sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
        sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::disabled(),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(5),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: qaqh_tool_core::tool_api::ToolCallSource::Model,
    })
}

fn blobs() -> Arc<dyn ArtifactBlobStore> {
    Arc::new(InMemoryBlobStore::default())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_server_tools_allowlist_filters_list_and_blocks_call() {
    let manager = McpManager::with_connect_factory(
        config_with(BTreeMap::from([(
            "files".to_owned(),
            server_cfg(Some(vec!["read_file".to_owned()]), true),
        )])),
        fast_settings(),
        mock_factory(vec!["read_file", "delete_repo"]),
    );
    let transport: Arc<dyn GatewayTransport> = Arc::new(ManagerTransport {
        manager: Arc::clone(&manager),
    });

    let list = McpListTool::new(Arc::clone(&transport))
        .run(stub_context(), McpListArgs { server: None, query: None })
        .await
        .expect("mcp_list must succeed");
    let ToolArtifact::McpCatalog { servers } = &list else {
        panic!("unexpected artifact: {list:?}");
    };
    let names: Vec<&str> = servers
        .iter()
        .flat_map(|server| server.tools.iter().map(|tool| tool.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec!["read_file"],
        "未列入白名单的工具不得出现在 mcp_list（旧实现全量放行）"
    );

    let call = McpCallTool::new(Arc::clone(&transport), blobs())
        .run(
            stub_context(),
            McpCallArgs {
                server: "files".to_owned(),
                tool: "delete_repo".to_owned(),
                args: json!({}),
            },
        )
        .await;
    let failure = call.expect_err("allowlist-miss must fail closed");
    assert_eq!(
        failure.stage,
        qaqh_tool_core::v2::ErrorStage::Policy,
        "越权工具必须在策略阶段就被拒绝: {failure:?}"
    );

    let allowed = McpCallTool::new(transport, blobs())
        .run(
            stub_context(),
            McpCallArgs {
                server: "files".to_owned(),
                tool: "read_file".to_owned(),
                args: json!({}),
            },
        )
        .await
        .expect("allowlisted tool must run");
    let ToolArtifact::External { preview, .. } = allowed else {
        panic!("unexpected artifact");
    };
    assert!(preview.contains("called:read_file"), "{preview}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_allowlist_denies_every_tool() {
    let manager = McpManager::with_connect_factory(
        config_with(BTreeMap::from([(
            "locked".to_owned(),
            server_cfg(Some(Vec::new()), true),
        )])),
        fast_settings(),
        mock_factory(vec!["read_file"]),
    );
    let transport: Arc<dyn GatewayTransport> = Arc::new(ManagerTransport {
        manager: Arc::clone(&manager),
    });
    let list = McpListTool::new(Arc::clone(&transport))
        .run(stub_context(), McpListArgs { server: None, query: None })
        .await
        .expect("list still answers");
    let ToolArtifact::McpCatalog { servers } = &list else {
        panic!("unexpected artifact");
    };
    assert_eq!(servers.len(), 1);
    assert!(
        servers[0].tools.is_empty(),
        "tools=[] 必须表达“一律拒绝”，而不是“未配置限制”"
    );

    let failure = McpCallTool::new(transport, blobs())
        .run(
            stub_context(),
            McpCallArgs {
                server: "locked".to_owned(),
                tool: "read_file".to_owned(),
                args: json!({}),
            },
        )
        .await
        .expect_err("empty allowlist denies all");
    assert_eq!(failure.stage, qaqh_tool_core::v2::ErrorStage::Policy);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_mcp_server_rejected_and_shut_down_on_toggle() {
    let manager = McpManager::with_connect_factory(
        config_with(BTreeMap::from([
            ("alpha".to_owned(), server_cfg(None, true)),
            ("beta".to_owned(), server_cfg(None, true)),
        ])),
        fast_settings(),
        mock_factory(vec!["read_file"]),
    );

    manager.get_or_connect("alpha").await.expect("alpha connects");
    manager.get_or_connect("beta").await.expect("beta connects");
    assert!(manager.connection("alpha").is_some());
    assert!(manager.connection("beta").is_some());

    let mut next = manager.config();
    next.servers.get_mut("alpha").unwrap().enabled = false;
    let report = manager.apply_config(next).await;
    assert!(
        report.updated.contains(&"alpha".to_owned()),
        "启停切换必须被识别为变更: {report:?}"
    );
    assert!(
        manager.connection("alpha").is_none(),
        "关闭单服必须立即回收其连接"
    );
    assert!(
        manager.connection("beta").is_some(),
        "其他服务不得被连带断开"
    );

    let transport = ManagerTransport {
        manager: Arc::clone(&manager),
    };
    assert_eq!(
        transport.authorized_servers(),
        vec!["beta".to_owned()],
        "已停用服务必须从授权面消失"
    );
    let error = match manager.get_or_connect("alpha").await {
        Ok(_) => panic!("disabled server must not connect"),
        Err(error) => error,
    };
    assert_eq!(error.kind, McpErrorKind::Disabled);

    let failure = McpCallTool::new(Arc::new(transport), blobs())
        .run(
            stub_context(),
            McpCallArgs {
                server: "alpha".to_owned(),
                tool: "read_file".to_owned(),
                args: json!({}),
            },
        )
        .await
        .expect_err("disabled server must not be callable");
    assert_eq!(failure.stage, qaqh_tool_core::v2::ErrorStage::Policy);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_servers_disabled_hides_the_whole_tool_surface() {
    let manager = McpManager::with_connect_factory(
        config_with(BTreeMap::from([(
            "alpha".to_owned(),
            server_cfg(None, false),
        )])),
        fast_settings(),
        mock_factory(vec!["read_file"]),
    );
    let transport = ManagerTransport {
        manager: Arc::clone(&manager),
    };
    assert!(
        transport.authorized_servers().is_empty(),
        "全部停用时授权面必须为空（engine 据此不注册 mcp_list/mcp_call）"
    );
    assert!(!manager.config().effective_enabled());
    let error = match manager.get_or_connect("alpha").await {
        Ok(_) => panic!("disabled server must not connect"),
        Err(error) => error,
    };
    assert_eq!(error.kind, McpErrorKind::Disabled);
}
