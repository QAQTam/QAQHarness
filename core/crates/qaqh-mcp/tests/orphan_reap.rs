
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
use qaqh_mcp::McpManager;
use qaqh_mcp::connection::LifecycleSettings;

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
        "qaqh-mcp-orphan-pid-{}-{tag}.txt",
        std::process::id()
    ))
}

fn server_cfg(tag: &str, mode: &str) -> McpServerConfig {
    let pids = pid_file(tag);
    let _ = std::fs::remove_file(&pids);
    McpServerConfig {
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
        url: String::new(),
        headers: BTreeMap::new(),
        tools: None,
        resources_enabled: true,
        default_timeout_secs: 60,
        max_concurrent_calls: 4,
        cwd: String::new(),
        enabled: true,
        origin: qaqh_config::config::McpServerOrigin::Local,
    }
}

fn cfg_with(tag: &str, mode: &str, idle_secs: u64) -> McpConfig {
    McpConfig {
        import_external: false,
        inject_resource_env_block: false,
        enabled: Some(true),
        idle_shutdown_secs: idle_secs,
        servers: BTreeMap::from([(tag.to_owned(), server_cfg(tag, mode))]),
    }
}

fn short_settings() -> LifecycleSettings {
    LifecycleSettings {
        connect_timeout: Duration::from_millis(500),
        reconnect_cooldown: Duration::from_millis(300),
        close_timeout: Duration::from_secs(2),
        idle_tick: Duration::from_millis(50),
        stderr_grace: Duration::from_millis(50),
    }
}

fn wait_pid_lines(tag: &str, expect: usize) -> Vec<u32> {
    let path = pid_file(tag);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "pid file never appeared: {path:?}"
        );
        if let Ok(text) = std::fs::read_to_string(&path) {
            let lines: Vec<u32> = text
                .lines()
                .filter_map(|line| line.trim().parse::<u32>().ok())
                .collect();
            if lines.len() >= expect {
                return lines;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    match pid_state(pid) {
        Some(state) => state != "Z",
        None => false,
    }
}
#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {

    true
}

#[cfg(unix)]
fn pid_state(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    let rest = stat.get(close + 1..)?;
    rest.split_whitespace().next().map(str::to_owned)
}

fn wait_all_gone(pids: &[u32], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pids.iter().all(|pid| !pid_alive(*pid)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    pids.iter().all(|pid| !pid_alive(*pid))
}

fn pgrp_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;

    let rest = stat.get(close + 1..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields.get(2)?.parse().ok()
}

fn group_empty(pg: u32) -> bool {
    let status = std::process::Command::new("pgrep")
        .arg("-g")
        .arg(pg.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("pgrep must run (procps installed)");
    !status.success()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_reaps_whole_group() {
    if !require_node("shutdown_reaps_whole_group") {
        return;
    }
    let manager = McpManager::with_settings(cfg_with("tree", "grandchild", 0), short_settings());
    let conn = manager.get_or_connect("tree").await.unwrap();
    let pids = wait_pid_lines("tree", 2);
    let (server_pid, grandchild_pid) = (pids[0], pids[1]);
    assert!(
        pid_alive(grandchild_pid),
        "grandchild 必须在 shutdown 前存活"
    );

    let pg = pgrp_of(server_pid).expect("server pgrp readable");
    assert!(
        pgrp_of(grandchild_pid) == Some(pg),
        "grandchild 必须与 server 同组（继承，未 setsid）"
    );

    manager.shutdown_all().await;

    assert!(
        wait_all_gone(&[server_pid, grandchild_pid], Duration::from_secs(5)),
        "shutdown 后必须全部退出：server({server_pid})={:?} grandchild({grandchild_pid})={:?}",
        pid_state(server_pid),
        pid_state(grandchild_pid)
    );
    assert!(group_empty(pg), "pgrep -g {pg} 必须为空——组杀覆盖整棵树");
    let _ = conn;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_failure_leaves_no_group() {
    if !require_node("connect_failure_leaves_no_group") {
        return;
    }
    let manager = McpManager::with_settings(cfg_with("deaf", "deaf", 0), short_settings());
    let attempt =
        tokio::time::timeout(Duration::from_secs(5), manager.get_or_connect("deaf")).await;
    assert!(
        attempt.is_err() || attempt.unwrap().is_err(),
        "deaf 必须连接失败/超时"
    );

    let pid = wait_pid_lines("deaf", 1)[0];
    let pg = pgrp_of(pid).expect("pgrp readable");
    assert!(
        wait_all_gone(&[pid], Duration::from_secs(5)),
        "connect 失败后 deaf 子进程（{pid}）必须被 drop 链组杀"
    );
    assert!(group_empty(pg), "组 {pg} 必须为空");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fixture_exits_on_stdin_eof() {
    if !require_node("fixture_exits_on_stdin_eof") {
        return;
    }

    let mut child = std::process::Command::new("node")
        .arg(fixture_path())
        .env("QAQH_TEST_MODE", "normal")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fixture");
    let pid = child.id();

    drop(child.stdin.take());

    let gone = wait_all_gone(&[pid], Duration::from_secs(5));

    let _ = child.kill();
    let _ = child.wait();
    assert!(gone, "stdin EOF 后 fixture 必须自退（pid {pid} 仍存活）");
}
