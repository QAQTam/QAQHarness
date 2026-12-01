
use std::time::{Duration, Instant};

use super::*;

fn plain(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&kind) = bytes.get(i) else { break };
        if kind == b'[' || kind == b']' {
            let csi = kind == b'[';
            i += 1;
            while i < bytes.len() {
                let byte = bytes[i];
                i += 1;
                if csi {
                    if (0x40..=0x7e).contains(&byte) {
                        break;
                    }
                } else if byte == 0x07 {
                    break;
                }
            }
        }
    }
    out
}

fn alnum_of(bytes: &[u8]) -> String {
    plain(bytes)
        .iter()
        .filter_map(|&b| char::from(b).is_ascii_alphanumeric().then_some(b as char))
        .collect()
}

fn attach(registry: &ShellRegistry, owner: &str, id: &str) -> ShellAttach {
    registry
        .attach(owner, id, 0)
        .unwrap_or_else(|error| panic!("attach {id} 失败: {error}"))
}

fn wait_for_markers(
    registry: &ShellRegistry,
    owner: &str,
    id: &str,
    marker: &str,
    min_times: usize,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let seen = alnum_of(&attach(registry, owner, id).replay);
        if seen.matches(marker).count() >= min_times {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "10s 内 {marker:?} 未出现 {min_times} 次，实际累积: {seen:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn typed_bytes_come_back_through_the_live_ring_not_a_journal() {
    let registry = ShellRegistry::new();
    let info = registry.open("device-test-1", ShellOpen::default()).expect("open shell");
    assert!(info.alive, "刚开的 shell 必须是活的");

    registry
        .write("device-test-1", &info.id, b"echo qaqhshellprobe\r")
        .expect("write");
    let seen = wait_for_markers(&registry, "device-test-1", &info.id, "qaqhshellprobe", 2);
    assert!(seen.contains("echoqaqhshellprobe"), "回显的那行命令必须完整在场: {seen:?}");

    let raw = String::from_utf8_lossy(&attach(&registry, "device-test-1", &info.id).replay)
        .to_lowercase();
    assert!(
        !raw.contains("session_event") && !raw.contains("\"seq\""),
        "shell 原始流里混进了会话帧文本：{raw}"
    );

    assert_eq!(
        registry.close("device-test-1", &info.id),
        Ok(ShellStopReason::Closed)
    );
    assert!(registry.list("device-test-1").is_empty(), "close 后必须从表里摘掉");
    assert!(registry.write("device-test-1", &info.id, b"x").is_err(), "已关闭的 shell 不接受打字");
}

#[test]
fn resize_reports_the_kernel_truth() {
    let registry = ShellRegistry::new();
    let info = registry
        .open(
            "device-test-2",
            ShellOpen { cols: Some(90), rows: Some(30), cwd: None, shell: None },
        )
        .expect("open shell");
    assert_eq!((info.cols, info.rows), (90, 30), "open 的尺寸必须来自请求,不是硬编码");

    let (cols, rows) = registry.resize("device-test-2", &info.id, 120, 40).expect("resize");
    assert_eq!((cols, rows), (120, 40), "resize 必须回报内核读回值");
    let listed = registry.list("device-test-2");
    assert_eq!((listed[0].cols, listed[0].rows), (120, 40), "list 必须显内核几何而非请求值");

    assert!(registry.resize("device-test-2", &info.id, 0, 0).is_err());
    let _ = registry.close("device-test-2", &info.id);
}

#[test]
fn disconnecting_a_viewer_does_not_kill_the_shell() {
    let registry = ShellRegistry::new();
    let info = registry.open("device-test-3", ShellOpen::default()).expect("open shell");

    for _ in 0..3 {
        assert!(attach(&registry, "device-test-3", &info.id).info.alive);
    }

    let listed = registry.list("device-test-3");
    assert_eq!(listed.len(), 1, "断联不得回收 shell");
    assert!(listed[0].alive);

    assert!(registry.sweep_idle(0).is_empty(), "ttl=0 必须整条 no-op");

    let _watched = attach(&registry, "device-test-3", &info.id);
    assert!(registry.sweep_idle(1).is_empty(), "挂着观看者时 idle 回收必须不动手");

    assert_eq!(registry.shutdown_owner("device-test-3"), 1, "device 吊销要连带收壳");
    assert!(registry.list("device-test-3").is_empty());
    assert_eq!(registry.shutdown_owner("device-test-3"), 0, "重复吊销不得双杀");
}

#[test]
fn another_device_cannot_touch_or_probe_a_shell() {
    let registry = ShellRegistry::new();
    let info = registry.open("device-owner", ShellOpen::default()).expect("open shell");

    for result in [
        registry.attach("device-thief", &info.id, 0).map(|_| ()),
        registry.write("device-thief", &info.id, b"x").map(|_| ()),
        registry.resize("device-thief", &info.id, 100, 30).map(|_| ()),
        registry.close("device-thief", &info.id).map(|_| ()),
    ] {
        let error = result.expect_err("跨 device 一律拒");
        assert_eq!(
            error,
            format!("qaqh-shell: no such shell for this caller: {}", info.id),
            "错误文案不得区分「不存在」与「不是你的」,否则就是存在性探针"
        );
    }

    assert_eq!(registry.list("device-owner").len(), 1);
    assert!(registry.list("device-thief").is_empty());
    assert_eq!(registry.shutdown_owner("device-thief"), 0, "吊销别人不得杀壳");

    let _ = registry.close("device-owner", &info.id);
}

#[test]
fn child_exit_is_observed_recorded_and_harvested() {
    let registry = ShellRegistry::new();
    let info = registry.open("device-test-5", ShellOpen::default()).expect("open shell");

    let mut attach = attach(&registry, "device-test-5", &info.id);
    assert!(attach.stopped.borrow().is_none(), "刚 attach 不该有终止事实");

    registry
        .write("device-test-5", &info.id, b"exit\r")
        .expect("write exit");

    let deadline = Instant::now() + Duration::from_secs(15);
    while attach.stopped.borrow_and_update().is_none() {
        assert!(Instant::now() < deadline, "15s 内没观察到子进程退出");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        *attach.stopped.borrow_and_update(),
        Some(ShellStopReason::ChildExited),
        "用户敲 exit 的会话，原因必须是 child_exited，不是 idle_reaped/daemon_shutdown"
    );
    assert!(
        registry.list("device-test-5").is_empty(),
        "退出即收割：死条目不许占着回放环等 daemon 关停"
    );

    match registry.attach("device-test-5", &info.id, 0) {
        Ok(_) => panic!("收割之后不得再 attach"),
        Err(error) => assert!(error.contains("no such shell"), "{error}"),
    }
}

#[test]
fn explicit_close_does_not_rewrite_a_recorded_terminal_fact() {
    let registry = ShellRegistry::new();
    let info = registry.open("device-test-6", ShellOpen::default()).expect("open shell");
    let mut attach = attach(&registry, "device-test-6", &info.id);
    registry
        .write("device-test-6", &info.id, b"exit\r")
        .expect("write exit");

    let deadline = Instant::now() + Duration::from_secs(15);
    let reason = loop {
        if let Some(reason) = *attach.stopped.borrow_and_update() {
            break reason;
        }
        assert!(Instant::now() < deadline, "15s 内没观察到退出");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(reason, ShellStopReason::ChildExited);

    assert!(registry.close("device-test-6", &info.id).is_err());
    assert_eq!(*attach.stopped.borrow_and_update(), Some(reason));
}

#[test]
fn shell_enum_rejects_unknown_names_and_resolves_known_ones() {
    let registry = ShellRegistry::new();
    match registry.open(
        "device-test-7",
        ShellOpen {
            shell: Some("rm -rf /".into()),
            ..Default::default()
        },
    ) {
        Err(error) => assert!(error.contains("unknown shell name"), "{error}"),
        Ok(info) => {
            let _ = registry.close("device-test-7", &info.id);
            panic!("任意可执行名不许开出 shell");
        }
    }

    let info = registry
        .open(
            "device-test-7",
            ShellOpen {
                cols: Some(80),
                rows: Some(24),
                cwd: None,
                shell: Some(if cfg!(windows) { "cmd" } else { "sh" }.into()),
            },
        )
        .expect("闭集名开启");
    let expected = if cfg!(windows) { "cmd" } else { "/sh" };
    assert!(
        info.shell.to_lowercase().contains(expected),
        "label 应是 daemon 解析路径，实得 {}",
        info.shell
    );
    assert!(registry.close("device-test-7", &info.id).is_ok());
}
