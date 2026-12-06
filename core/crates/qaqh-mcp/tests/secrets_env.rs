
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_config::secrets::SecretStore;
use qaqh_mcp::McpManager;
use qaqh_mcp::connection::LifecycleSettings;

const E2E_SECRET: &str = "sk-e2e-SECRET-42";

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcp_stdio_server.mjs")
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secret_placeholder_resolves_into_child_env() {
    if !node_available() {
        eprintln!("[skip] secret_placeholder_resolves_into_child_env: 本机无 node（环境性跳过）");
        return;
    }
    let dir = std::env::temp_dir().join(format!("qaqh-mcp-secrets-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pid_file = dir.join("dump.txt");

    let secrets = SecretStore::new(dir.join("secrets.toml"));
    secrets.set_mcp("e2e_key", E2E_SECRET).unwrap();

    let server = McpServerConfig {
        transport: McpTransportKind::Stdio,
        command: "node".to_owned(),
        args: vec![fixture_path().to_string_lossy().to_string()],
        env: BTreeMap::from([
            (
                "QAQH_TEST_PID_FILE".to_owned(),
                pid_file.to_string_lossy().to_string(),
            ),
            ("QAQH_TEST_MODE".to_owned(), "envdump".to_owned()),

            ("API_KEY".to_owned(), "${secret:e2e_key}".to_owned()),
        ]),
        url: String::new(),
        headers: BTreeMap::new(),
        tools: None,
        resources_enabled: true,
        default_timeout_secs: 60,
        max_concurrent_calls: 1,
        cwd: String::new(),
        enabled: true,
        origin: qaqh_config::config::McpServerOrigin::Local,
    };
    let cfg = McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: 0,
        servers: BTreeMap::from([("echoenv".to_owned(), server)]),
    };
    let manager = McpManager::with_secret_store(cfg, LifecycleSettings::default(), secrets);

    let conn = manager.get_or_connect("echoenv").await.unwrap();
    let tools = tokio::time::timeout(Duration::from_secs(15), conn.probe_tools())
        .await
        .expect("握手应在 15s 内完成")
        .unwrap();
    assert_eq!(
        tools,
        vec!["echo", "slow"],
        "fixture 现暴露 echo/slow（M1-5 起含 slow）"
    );

    let dump = std::fs::read_to_string(&pid_file).expect("fixture 应写 pid 文件");
    let lines: Vec<&str> = dump.lines().collect();
    assert_eq!(lines.len(), 3, "envdump 三行：{dump:?}");
    assert_eq!(lines[1], E2E_SECRET, "子进程收到的是解析值，而非占位符");
    assert_ne!(lines[1], "${secret:e2e_key}", "占位符绝不能原样到达子进程");
    assert_eq!(lines[2], "envdump", "非占位符 env 原样透传");

    let pid: u32 = lines[0].parse().unwrap();
    manager.shutdown_all().await;
    let path = PathBuf::from(format!("/proc/{pid}"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while path.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!path.exists(), "子进程组应被 reap（pid {pid} 仍在）");

    let _ = std::fs::remove_dir_all(&dir);
}
