use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::runtime::{BootOptions, CoreRuntime};

pub(crate) fn daemon_channel() -> String {
    crate::runtime::daemon_channel()
}

/// 平台相关的瞬时 accept 错误判定：EMFILE/ENFILE/ENOBUFS/ECONNABORTED/EINTR。
/// 判定不到的未知错误一律按致命处理（fail-closed）。
fn transient_accept_error(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::RawFd;
        const EMFILE: RawFd = 24;
        const ENFILE: RawFd = 23;
        const ENOBUFS: RawFd = 105;
        const ECONNABORTED: RawFd = 103;
        const EINTR: RawFd = 4;
        matches!(
            error.raw_os_error(),
            Some(EMFILE | ENFILE | ENOBUFS | ECONNABORTED | EINTR)
        )
    }
    #[cfg(windows)]
    {
        // ERROR_NO_MORE_FILES(18)/ERROR_TOO_MANY_OPEN_FILES(4) 等价 fd 耗尽；
        // ERROR_OPERATION_ABORTED(995) 为中断。其余（pipe 断开等）按致命。
        matches!(
            error.raw_os_error(),
            Some(18 | 4 | 995)
        )
    }
}

pub async fn run() -> Result<(), String> {
    let runtime = CoreRuntime::boot(BootOptions::serve()).await?;
    let shutdown = runtime.shutdown_token();
    spawn_signal_shutdown(shutdown.clone());
    let data_root = runtime.data_root().to_path_buf();

    let mut listener = runtime.bind_endpoint().await?;
    let v3_endpoint = crate::v3_server::endpoint::local_ipc_endpoint(
        &runtime.state().config,
        runtime.endpoint_path(),
    );
    if let Err(error) = crate::v3_server::endpoint::publish(&data_root, &v3_endpoint) {
        runtime.retire_endpoint();
        return Err(format!("publish daemon.endpoint: {error}"));
    }

    let v3_task = {
        let mut v3_shutdown = shutdown.subscribe();
        let state = Arc::clone(runtime.state());
        let backend = runtime.backend().clone();
        let v3_shutdown_sender = shutdown.clone();
        let data_root = data_root.clone();
        tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                while let Some(joined) = connections.try_join_next() {
                    match joined {
                        Ok(()) => {}
                        Err(error) => log::warn!("v3 connection task failed: {error}"),
                    }
                }
                tokio::select! {
                    changed = v3_shutdown.changed() => {
                        if changed.is_err() || *v3_shutdown.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok(transport) => {
                                // 单进程本地 IPC；上限防 fd 泄漏 / 重连风暴耗尽句柄。
                                const MAX_PEERS: u64 = 64;
                                if state.peers.load(std::sync::atomic::Ordering::Relaxed) >= MAX_PEERS {
                                    log::warn!("v3 peer limit {MAX_PEERS} reached; dropping new connection");
                                    continue;
                                }
                                let server = crate::v3_server::V3Server::with_backend(
                                    transport,
                                    Arc::clone(&state),
                                    backend.clone(),
                                );
                                connections.spawn(async move {
                                    if let Err(error) = server.serve().await {
                                        log::warn!("v3 connection ended: {error}");
                                    }
                                });
                            }
                            Err(error) => {
                                // 瞬时错误（fd 耗尽 / 中断）：退避重试，绝不因一次 accept 失败
                                // 停掉整个 daemon（旧实现 send_replace(true) 全机断流）。
                                let transient = matches!(
                                    error.kind(),
                                    std::io::ErrorKind::Interrupted
                                        | std::io::ErrorKind::OutOfMemory
                                        | std::io::ErrorKind::ConnectionAborted
                                ) || transient_accept_error(&error);
                                if transient {
                                    log::warn!("v3 local IPC accept transient failure, backing off: {error}");
                                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                                    continue;
                                }
                                // 致命错误（endpoint 消失 / 句柄失效）：retire + 停机。
                                log::error!("v3 local IPC accept failed: {error}");
                                if let Err(error) = crate::v3_server::endpoint::retire(&data_root) {
                                    log::error!("retire daemon.endpoint after V3 accept failure: {error}");
                                }
                                v3_shutdown_sender.send_replace(true);
                                break;
                            }
                        }
                    }
                }
            }
            connections.shutdown().await;
        })
    };

    {
        let mut shutdown_rx = shutdown.subscribe();
        let _ = shutdown_rx.wait_for(|flag| *flag).await;
    }
    let _ = shutdown.send_replace(true);
    if tokio::time::timeout(std::time::Duration::from_secs(3), v3_task)
        .await
        .is_err()
    {
        log::warn!("v3 local IPC task timed out during shutdown (3s); continuing exit");
    }
    if tokio::time::timeout(std::time::Duration::from_secs(4), runtime.shutdown())
        .await
        .is_err()
    {
        log::warn!("runtime.shutdown() timed out (4s); forcing endpoint retirement");
    }
    runtime.retire_endpoint();
    log::logger().flush();
    Ok(())
}

pub fn random_hex() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn spawn_signal_shutdown(shutdown: watch::Sender<bool>) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let ctrl_c = tokio::signal::ctrl_c();
            let sigterm = async move {
                match signal(SignalKind::terminate()) {
                    Ok(mut stream) => {
                        stream.recv().await;
                    }
                    Err(error) => {
                        log::error!("[core] SIGTERM handler install failed: {error}");

                        std::future::pending::<()>().await;
                    }
                }
            };
            tokio::select! {
                _ = ctrl_c => {}
                _ = sigterm => {}
            }
        }
        #[cfg(not(unix))]
        {
            if tokio::signal::ctrl_c().await.is_err() {
                log::error!("[core] ctrl_c handler unavailable");
                return;
            }
        }
        log::info!("[core] termination signal received — entering graceful shutdown");
        let _ = shutdown.send(true);
    });
}