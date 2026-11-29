//! L-11 反证：shell 写入不得等待任何树内注册表锁（v4.10 P5-3：中央
//! `registry` 锁已由 Per-Root Actor 的每树串行化锁取代——持有某一棵树的
//! 锁绝不能把用户 shell 的 stdin 写入也钉死）。

use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::*;

const OWNER: &str = "device-shell-lock-regression";
const FAST_PATH_MAX: Duration = Duration::from_millis(10);

/// 与 init 同构的两段装配（省去 MCP/热重载副作用）：先建 service（roots 空
/// 槽）→ 宿主束以克隆装配（共享同一 `Arc<OnceLock>`）→ 目录回填槽位。
fn isolated_service() -> (tempfile::TempDir, QaqhService) {
    let dir = tempfile::tempdir().expect("isolated data root");
    let owners = Arc::new(
        qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
            .expect("open owners db"),
    );
    let service = QaqhService {
        roots: Arc::new(OnceLock::new()),
        shells: Arc::new(crate::shell::ShellRegistry::new()),
        hub: OnceLock::new(),
        owners: Arc::clone(&owners),
        siwc: OnceLock::new(),
        dsaccount: OnceLock::new(),
    };
    let tool_hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
    let trusted_folders = {
        let _guard = crate::test_env::ENV_LOCK.blocking_lock();
        Arc::new(qaqh_workspace::TrustedFolderStore::load_default())
    };
    let directory = Arc::new(crate::actors::RootDirectory::new(
        owners,
        Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
        trusted_folders,
        tool_hosts,
    ));
    let _ = service.roots.set(directory);
    (dir, service)
}

#[test]
fn shell_write_remains_responsive_while_registry_lock_is_held() {
    let (_dir, service) = isolated_service();
    let shell = service
        .shell_open(
            OWNER,
            &crate::ringing::service_methods::ShellOpenParams::default(),
        )
        .expect("open shell before taking the tree lock");

    // 旧实现（中央锁形态）先取 registry guard 再写 stdin，写入线程会一直卡到
    // guard 释放。用有界 channel 等回执，让旧实现响亮超时而不是把测试进程永久挂住。
    // 这里先确保一棵树存在，再持有它的树内串行化锁。
    let _handle = service
        .root_directory()
        .ensure_tree("lock-test-root")
        .expect("ensure lock-test tree");
    let tree = service
        .root_directory()
        .tree_registry("lock-test-root")
        .expect("tree registry must be registered after ensure_tree");
    let writer_service = service.clone();
    let shell_id = shell.id.clone();
    let (tx, rx) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        let started = Instant::now();
        let result = writer_service.shell_stdin(OWNER, &shell_id, b"x");
        tx.send((started.elapsed(), result))
            .expect("shell write result channel");
    });

    let received = rx.recv_timeout(Duration::from_secs(2));
    drop(tree);
    let (elapsed, result) = match received {
        Ok(outcome) => outcome,
        Err(_) => {
            writer
                .join()
                .expect("blocked shell writer must finish after unlock");
            service.shutdown_shells();
            panic!("L-11 回归：树内注册表锁被持有时 shell write 未能及时返回");
        }
    };
    writer.join().expect("shell writer thread panicked");
    service.shutdown_shells();
    result.expect("shell write succeeds after the tree lock is released");
    assert!(
        elapsed < FAST_PATH_MAX,
        "L-11 回归：shell write 等待树内注册表锁，耗时 {elapsed:?}，上限 {FAST_PATH_MAX:?}"
    );
}
