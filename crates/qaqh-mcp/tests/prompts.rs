//! prompts/get 桥接语义验收（v4.9 P4-4 后从 resources.rs 迁出：聚合资源工具
//! 随 v1 动态投影处决；prompts/get 不是 `tools/call`、无 v2 工具面对应物，
//! 阻塞桥 `bridge_for_tests::get_prompt_blocking` 保留）。
//!
//! 用例映射（in-memory mock，显式注入连接——不触碰全局槽位，用例可并行）：
//!
//! | 用例 | 覆盖 |
//! |---|---|
//! | `get_prompt_holds_the_inflight_guard` | 在飞窗口 inflight 守卫（E-2：idle 回收不撕正在服务的连接） |
//! | `get_prompt_times_out_and_frees_the_service_lock` | 挂死 server 超时硬顶 + service 锁释放 |

#![allow(clippy::unwrap_used)] // 测试代码豁免（仓库惯例，见 clippy.toml）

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

// ── mock：prompts-only（greet / slow_prompt / hang 三靶）──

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
            // 慢提示靶：inflight 守卫用例（结果未到才可观察在飞窗口）。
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
            // 挂死提示靶：timeout 硬顶用例（永不返回）。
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

// ── mock 工厂（resources.rs/call_path.rs 模式）──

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
            // 显式 drop（JoinHandle 是 future，`let _` 触发 let_underscore_future）。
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

// ── 夹具 ──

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
    };
    McpManager::with_connect_factory(cfg, settings, mock_factory())
}

// ── 盲区复扫 #39：prompts/get 必须与 tools/call、resources/read 同款保障 ──

/// `get_prompt` 在飞期间必须占用 inflight 守卫：
/// ① idle watchdog 不得回收正在服务 RPC 的连接；
/// ② 挂死 server 由调用方 timeout 硬顶，不得永久钉住 service 锁；
/// ③ transport 断连 → handle_crash 标记（status 不再停在 Connected）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_prompt_holds_the_inflight_guard() {
    let manager = make_manager_named(Some("alpha"));
    let conn = manager.get_or_connect("alpha").await.expect("connect");
    conn.arm_idle_reclaim_for_tests(Duration::ZERO);

    // fixture 的 slow_prompt 睡 3s：在飞窗口内 inflight 必须 > 0。
    let (tx, rx) = std::sync::mpsc::channel();
    let conn_task = Arc::clone(&conn);
    std::thread::spawn(move || {
        let outcome = qaqh_mcp::bridge_for_tests::get_prompt_blocking(
            &conn_task,
            "slow_prompt",
            None,
            Duration::from_secs(5),
        );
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
    // 守卫归还后连接仍在（未被 idle watchdog 撕掉）。
    let _ = rx.recv_timeout(Duration::from_secs(10));
    assert!(
        matches!(conn.status(), qaqh_mcp::ConnStatus::Connected { .. }),
        "connection must survive a prompt call: {:?}",
        conn.status()
    );
}

/// 挂死 server 的 `prompts/get` 必须被超时硬顶并释放 service 锁
/// （对齐 `call_tool` / `read_resource`：`mcp_timeout`，非永久挂起）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_prompt_times_out_and_frees_the_service_lock() {
    let manager = make_manager_named(Some("alpha"));
    let conn = manager.get_or_connect("alpha").await.expect("connect");
    let timeout = Duration::from_millis(250);

    let started = Instant::now();
    let result = tokio::task::block_in_place(|| {
        qaqh_mcp::bridge_for_tests::get_prompt_blocking(&conn, "hang", None, timeout)
    });
    let elapsed = started.elapsed();
    let error = result.expect_err("hung prompt must not succeed");
    assert_eq!(error.kind.code(), "mcp_timeout", "{error:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "timeout must release the call well before the server finishes: {elapsed:?}"
    );

    // service 锁已释放：下一次 RPC 不被钉住。
    let ok = tokio::task::block_in_place(|| {
        qaqh_mcp::bridge_for_tests::get_prompt_blocking(&conn, "greet", None, timeout)
    });
    assert!(
        ok.is_ok(),
        "service lock must be free after timeout: {ok:?}"
    );
}
