
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::connection::{ConnectFactory, LifecycleSettings};
use qaqh_mcp::error::McpErrorKind;
use qaqh_mcp::{ConnStatus, McpManager, install_manager, manager_slot};
use rmcp::RoleServer;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, RequestContext, ServiceExt};
use serde_json::json;

#[derive(Debug, Default, Clone)]
struct MockServer;

impl ServerHandler for MockServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info.name = "lifecycle-mock".into();
        info.server_info.version = "0.1.0".into();
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let schema = json!({ "type": "object", "properties": {} });
        let tool = Tool::new(
            "echo",
            "echo back",
            Arc::new(schema.as_object().unwrap().clone()),
        );
        Ok(ListToolsResult::with_all_items(vec![tool]))
    }
}

#[derive(Default)]
struct MockControl {
    attempts: AtomicU32,
    fail_next: AtomicBool,
    generations: StdMutex<Vec<tokio::task::AbortHandle>>,
}

impl MockControl {
    fn attempts(&self) -> u32 {
        self.attempts.load(Ordering::SeqCst)
    }

    fn crash_latest(&self) {
        let handle = self
            .generations
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("at least one mock generation exists");
        handle.abort();
    }
}

fn mock_factory(control: Arc<MockControl>) -> ConnectFactory {
    Arc::new(move |name, _cfg| {
        let name = name.to_owned();
        control.attempts.fetch_add(1, Ordering::SeqCst);
        if control.fail_next.swap(false, Ordering::SeqCst) {
            let error: Box<dyn std::error::Error + Send + Sync> =
                "injected connect failure".to_owned().into();
            return Box::pin(async move { Err(error) });
        }
        let control = Arc::clone(&control);
        Box::pin(async move {
            let (client_half, server_half) = tokio::io::duplex(64 * 1024);
            let (c_read, c_write) = tokio::io::split(client_half);
            let (s_read, s_write) = tokio::io::split(server_half);
            let server_task = tokio::spawn(async move {
                let service = MockServer.serve((s_read, s_write)).await.map_err(
                    |e| -> Box<dyn std::error::Error + Send + Sync> {
                        format!("mock server init failed: {e}").into()
                    },
                )?;
                service.waiting().await.map_err(
                    |e| -> Box<dyn std::error::Error + Send + Sync> {
                        format!("mock server wait failed: {e}").into()
                    },
                )?;
                Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
            });
            control
                .generations
                .lock()
                .unwrap()
                .push(server_task.abort_handle());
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

fn mock_server_cfg() -> McpServerConfig {
    McpServerConfig {
        transport: McpTransportKind::Stdio,
        command: "unused-by-mock".to_owned(),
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
    }
}

fn mock_cfg(idle_secs: u64) -> McpConfig {
    McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: idle_secs,
        servers: BTreeMap::from([("mock".to_owned(), mock_server_cfg())]),
    }
}

fn test_settings() -> LifecycleSettings {
    LifecycleSettings {
        connect_timeout: Duration::from_millis(500),
        reconnect_cooldown: Duration::from_millis(300),
        close_timeout: Duration::from_secs(2),
        idle_tick: Duration::from_millis(50),
        stderr_grace: Duration::from_millis(50),
    }
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn require_node(test: &str) -> bool {
    if node_available() {
        return true;
    }
    eprintln!("[skip] {test}: 本机无 node，真 stdio 夹具无法运行（环境性跳过，非断言放宽）");
    false
}

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_stdio_server.mjs")
}

fn pid_file(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "qaqh-mcp-lifecycle-pid-{}-{tag}.txt",
        std::process::id()
    ))
}

fn subprocess_cfg(tag: &str, mode: &str, idle_secs: u64) -> McpConfig {
    let pids = pid_file(tag);
    let _ = std::fs::remove_file(&pids);
    let server = McpServerConfig {
        transport: McpTransportKind::Stdio,
        command: "node".to_owned(),
        args: vec![fixture_path().to_string_lossy().to_string()],
        env: BTreeMap::from([
            (
                "QAQH_TEST_PID_FILE".to_owned(),
                pids.to_string_lossy().to_string(),
            ),
            ("QAQH_TEST_MODE".to_owned(), mode.to_owned()),
        ]),
        ..mock_server_cfg()
    };
    McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: idle_secs,
        servers: BTreeMap::from([(tag.to_owned(), server)]),
    }
}

async fn wait_pid_file(path: &Path) -> Option<u32> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return Some(pid);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

#[cfg(target_os = "linux")]
async fn wait_pid_gone(pid: u32, timeout: Duration) -> bool {
    let path = PathBuf::from(format!("/proc/{pid}"));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    !path.exists()
}

fn connect_err(
    result: Result<Arc<qaqh_mcp::ServerConnection>, qaqh_mcp::error::McpError>,
) -> qaqh_mcp::error::McpError {
    match result {
        Ok(_) => panic!("expected connect error"),
        Err(error) => error,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_in_memory_serves_tools_list() {
    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );

    let conn = manager.get_or_connect("mock").await.unwrap();
    assert_eq!(conn.name(), "mock");

    let tools = conn.probe_tools().await.unwrap();
    assert_eq!(tools, vec!["echo"], "Auto→legacy 握手后 tools/list 应可用");
    assert_eq!(conn.status(), ConnStatus::Connected { inflight: 0 });
    assert_eq!(control.attempts(), 1, "幂等 get_or_connect 不应重复连接");

    let again = manager.get_or_connect("mock").await.unwrap();
    assert_eq!(again.name(), "mock");
    assert_eq!(control.attempts(), 1);

    manager.shutdown_all().await;
    assert!(manager.shutting_down());
    assert_eq!(conn.status(), ConnStatus::ShuttingDown);
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_timeout_kills_deaf_child() {
    if !require_node("connect_timeout_kills_deaf_child") {
        return;
    }

    let manager = McpManager::with_settings(subprocess_cfg("deaf", "deaf", 0), test_settings());

    let attempt = tokio::time::timeout(Duration::from_secs(5), manager.get_or_connect("deaf"))
        .await
        .expect("connect_timeout=500ms 应先于外层 5s 兜底触发");
    let err = connect_err(attempt);
    assert_eq!(err.kind, McpErrorKind::ConnectTimeout, "实际：{err}");

    let pid = wait_pid_file(&pid_file("deaf"))
        .await
        .expect("deaf fixture 应写入 pid 文件");
    assert!(
        wait_pid_gone(pid, Duration::from_secs(5)).await,
        "connect 超时后 deaf 子进程应被组杀（pid {pid} 仍在）"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crash_marks_disconnected_then_reconnects() {
    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );

    let conn = manager.get_or_connect("mock").await.unwrap();
    assert!(conn.probe_tools().await.is_ok());

    control.crash_latest();
    let err = conn.probe_tools().await.unwrap_err();
    assert_eq!(err.kind, McpErrorKind::ServerCrashed, "当前调用不重试");
    assert_eq!(conn.status(), ConnStatus::Disconnected);

    assert!(manager.connection("mock").is_some(), "连接对象仍在纳管");

    manager.get_or_connect("mock").await.unwrap();
    let tools = conn.probe_tools().await.unwrap();
    assert_eq!(tools, vec!["echo"]);
    assert_eq!(control.attempts(), 2, "单次重启恰一次 spawn");

    manager.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_restart_arms_cooldown() {
    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );

    let conn = manager.get_or_connect("mock").await.unwrap();
    assert!(conn.probe_tools().await.is_ok());
    control.crash_latest();
    assert!(conn.probe_tools().await.is_err());

    control.fail_next.store(true, Ordering::SeqCst);
    let err = connect_err(manager.get_or_connect("mock").await);
    assert_eq!(
        err.kind,
        McpErrorKind::ConnectFailed,
        "重启失败报 CONNECT_FAILED"
    );

    let err = connect_err(manager.get_or_connect("mock").await);
    assert_eq!(err.kind, McpErrorKind::ConnectFailed);
    assert!(
        err.message.contains("cooldown"),
        "冷却期报错应说明冷却：{err}"
    );
    assert_eq!(control.attempts(), 2, "冷却期内不应再 spawn");
    assert!(
        matches!(conn.status(), ConnStatus::Cooling { .. }),
        "状态应为 Cooling，实际 {:?}",
        conn.status()
    );

    tokio::time::sleep(Duration::from_millis(450)).await;
    manager.get_or_connect("mock").await.unwrap();
    let tools = conn.probe_tools().await.unwrap();
    assert_eq!(tools, vec!["echo"]);
    assert_eq!(control.attempts(), 3);

    manager.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_reclaim_fires_then_reconnects() {
    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(1),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );

    let conn = manager.get_or_connect("mock").await.unwrap();
    assert!(conn.probe_tools().await.is_ok());
    assert_eq!(control.attempts(), 1);

    tokio::time::sleep(Duration::from_millis(1400)).await;
    assert_eq!(
        conn.status(),
        ConnStatus::Disconnected,
        "idle watchdog 应已回收连接"
    );
    assert_eq!(control.attempts(), 1, "idle 回收不产生新 spawn");

    manager.get_or_connect("mock").await.unwrap();
    let tools = conn.probe_tools().await.unwrap();
    assert_eq!(tools, vec!["echo"]);
    assert_eq!(control.attempts(), 2);

    manager.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_gate_rejects_further_work() {

    let disabled = McpManager::new(McpConfig::default());
    let err = connect_err(disabled.get_or_connect("anything").await);
    assert_eq!(err.kind, McpErrorKind::Disabled);

    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );

    let err = connect_err(manager.get_or_connect("nope").await);
    assert_eq!(err.kind, McpErrorKind::NotFound);
    assert!(err.message.contains("mock"), "报错应列出可用 server 名");

    let conn = manager.get_or_connect("mock").await.unwrap();
    assert!(conn.probe_tools().await.is_ok());
    manager.shutdown_all().await;

    let err = connect_err(manager.get_or_connect("mock").await);
    assert_eq!(err.kind, McpErrorKind::Shutdown);
    let err = conn.ensure_connected().await.unwrap_err();
    assert_eq!(err.kind, McpErrorKind::Shutdown, "重连被闸拒绝");
    assert_eq!(conn.status(), ConnStatus::ShuttingDown);
    assert_eq!(control.attempts(), 1, "闸后不应再 spawn");
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subprocess_connect_and_shutdown_reaps_child() {
    if !require_node("subprocess_connect_and_shutdown_reaps_child") {
        return;
    }
    let manager = McpManager::new(subprocess_cfg("real", "normal", 0));

    let conn = manager.get_or_connect("real").await.unwrap();
    let tools = tokio::time::timeout(Duration::from_secs(15), conn.probe_tools())
        .await
        .expect("真 stdio 握手应在 15s 内完成（含 Auto 探测回退）")
        .unwrap();
    assert_eq!(
        tools,
        vec!["echo", "slow"],
        "node fixture 应暴露 echo/slow 工具"
    );

    let pid = wait_pid_file(&pid_file("real"))
        .await
        .expect("fixture 应写入 pid 文件");

    manager.shutdown_all().await;
    assert!(
        wait_pid_gone(pid, Duration::from_secs(5)).await,
        "shutdown_all 后子进程组应被 reap（pid {pid} 仍在）"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manager_slot_defaults_to_disabled_and_swaps() {

    let err = connect_err(manager_slot().get_or_connect("anything").await);
    assert_eq!(err.kind, McpErrorKind::Disabled);

    let control = Arc::new(MockControl::default());
    let mine = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );
    let _previous = install_manager(Arc::clone(&mine));

    let conn = manager_slot().get_or_connect("mock").await.unwrap();
    let tools = conn.probe_tools().await.unwrap();
    assert_eq!(tools, vec!["echo"]);
    mine.shutdown_all().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apply_config_diff_semantics() {
    let control = Arc::new(MockControl::default());
    let manager = McpManager::with_connect_factory(
        mock_cfg(0),
        test_settings(),
        mock_factory(Arc::clone(&control)),
    );
    let original = manager.get_or_connect("mock").await.unwrap();

    let report = manager.apply_config(mock_cfg(0)).await;
    assert_eq!(report.kept, vec!["mock"]);
    assert!(report.added.is_empty() && report.removed.is_empty() && report.updated.is_empty());
    let after_noop = manager.get_or_connect("mock").await.unwrap();
    assert!(
        Arc::ptr_eq(&original, &after_noop),
        "kept 语义：连接对象必须原样保留"
    );

    let mut changed = mock_cfg(0);
    changed
        .servers
        .get_mut("mock")
        .unwrap()
        .default_timeout_secs = 30;
    let report = manager.apply_config(changed).await;
    assert_eq!(report.updated, vec!["mock"]);
    assert!(
        matches!(
            original.status(),
            ConnStatus::Disconnected | ConnStatus::ShuttingDown
        ),
        "updated → 旧连接关闭（close 路径标 Disconnected；gate 路径标 ShuttingDown）"
    );

    let mut reshaped = mock_cfg(0);
    reshaped
        .servers
        .get_mut("mock")
        .unwrap()
        .default_timeout_secs = 30;
    reshaped
        .servers
        .insert("second".to_owned(), mock_server_cfg());
    reshaped.servers.insert("second".to_owned(), {
        let mut cfg = mock_server_cfg();
        cfg.command = "unused-second".to_owned();
        cfg
    });
    reshaped.servers.remove("mock");
    reshaped
        .servers
        .insert("other".to_owned(), mock_server_cfg());
    let report = manager.apply_config(reshaped).await;
    assert!(report.added.contains(&"second".to_owned()), "{report:?}");
    assert!(report.added.contains(&"other".to_owned()), "{report:?}");
    assert!(report.removed.contains(&"mock".to_owned()), "{report:?}");

    let mut off = manager.config();
    off.enabled = Some(false);
    let _report = manager.apply_config(off).await;
    assert!(manager.config().servers.contains_key("other"), "配置面保留");
    let error = match manager.get_or_connect("other").await {
        Ok(_) => panic!("disabled manager must reject calls"),
        Err(error) => error,
    };
    assert!(matches!(error.kind, McpErrorKind::Disabled), "{error}");

    let report = manager.apply_config(mock_cfg(0)).await;
    let _ = report;
    manager.get_or_connect("mock").await.expect("re-enabled");
    manager.shutdown_all().await;
}
