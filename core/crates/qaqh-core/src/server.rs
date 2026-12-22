use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::runtime::{BootOptions, CoreRuntime};

pub(crate) fn daemon_channel() -> String {
    crate::runtime::daemon_channel()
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
                        let transport = match accepted {
                            Ok(transport) => transport,
                            Err(error) => {
                                log::error!("v3 local IPC accept failed: {error}");
                                if let Err(error) = crate::v3_server::endpoint::retire(&data_root) {
                                    log::error!("retire daemon.endpoint after V3 accept failure: {error}");
                                }
                                v3_shutdown_sender.send_replace(true);
                                break;
                            }
                        };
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