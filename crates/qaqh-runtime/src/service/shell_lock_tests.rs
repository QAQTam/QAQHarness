//! L-11 反证：shell 写入不得等待任何树内注册表锁（v4.10 P5-3：中央
//! `registry` 锁已由 Per-Root Actor 的每树串行化锁取代——持有某一棵树的
//! 锁绝不能把用户 shell 的 stdin 写入也钉死）。

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::*;

const OWNER: &str = "device-shell-lock-regression";
const FAST_PATH_MAX: Duration = Duration::from_millis(10);

/// 与 init 同构的两段装配（省去 MCP/热重载副作用）：先建 service（roots 空
/// 槽）→ 宿主束以克隆装配（共享同一 `Arc<OnceLock>`）→ 目录回填槽位。
async fn isolated_service() -> (tempfile::TempDir, QaqhService) {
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
        let _guard = crate::test_env::ENV_LOCK.lock().await;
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

/// v4.12 P6-3：shell 面已原生异步（PTY 叶子在阻塞池），本用例随之进 Tokio；
/// 专用线程实拿并持续持有 `tree.lock()`（同步屏障确认已持锁，且主任务先用
/// `try_lock().is_err()` 证真），同时发起 `shell_stdin` 验证不互堵。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_write_remains_responsive_while_registry_lock_is_held() {
    let (_dir, service) = isolated_service().await;
    let shell = service
        .shell_open(OWNER, &crate::shell::ShellOpenParams::default())
        .await
        .expect("open shell before taking the tree lock");

    // 旧实现（中央锁形态）先取 registry guard 再写 stdin，写入线程会一直卡到
    // guard 释放。用有界等待等回执，让旧实现响亮超时而不是把测试进程永久挂住。
    // 这里先确保一棵树存在，再由专用持锁线程真正持有它的树内串行化锁。
    let _handle = service
        .root_directory()
        .ensure_tree("lock-test-root")
        .expect("ensure lock-test tree");
    let tree = service
        .root_directory()
        .tree_registry("lock-test-root")
        .expect("tree registry must be registered after ensure_tree");
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder_tree = Arc::clone(&tree);
    let holder = std::thread::spawn(move || {
        let guard = holder_tree.lock().expect("lock tree registry");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
        drop(guard);
    });
    locked_rx.await.expect("tree lock holder acquired guard");
    assert!(
        tree.try_lock().is_err(),
        "tree registry lock must actually be held during shell write"
    );

    let (tx, rx) = tokio::sync::oneshot::channel();
    let writer_service = service.clone();
    let shell_id = shell.id.clone();
    let writer = tokio::spawn(async move {
        let started = Instant::now();
        let result = writer_service.shell_stdin(OWNER, &shell_id, b"x").await;
        let _ = tx.send((started.elapsed(), result));
    });

    let received = tokio::time::timeout(Duration::from_secs(2), rx).await;
    let _ = release_tx.send(());
    holder.join().expect("tree lock holder thread panicked");
    let (elapsed, result) = match received {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(_)) | Err(_) => {
            let _ = writer.await;
            service.shutdown_shells();
            panic!("L-11 回归：树内注册表锁被持有时 shell write 未能及时返回");
        }
    };
    writer.await.expect("shell writer task panicked");
    service.shutdown_shells();
    result.expect("shell write succeeds after the tree lock is released");
    assert!(
        elapsed < FAST_PATH_MAX,
        "L-11 回归：shell write 等待树内注册表锁，耗时 {elapsed:?}，上限 {FAST_PATH_MAX:?}"
    );
}
