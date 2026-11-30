use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Mutex};

use qaqh_ringing_runtime::pairing::PairingTable;
use qaqh_runtime::QaqhService;
use qaqh_v3_transport::bind_local_ipc;
use tokio::sync::watch;
use tokio::task::JoinSet;

pub(crate) fn daemon_channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

pub async fn run() -> Result<(), String> {
    let data_root = qaqh_types::platform::ensure_data_root().map_err(stringify)?;
    let _lock = acquire_single_instance()?;
    let epoch = random_hex();

    let service = QaqhService::init(qaqh_types::platform::data_dir());

    let pending_commands = Arc::new(Mutex::new(qaqh_ringing_runtime::PendingCommandStore::new(
        service.owners().db().clone(),
    )));
    let hub = Arc::new(qaqh_ringing_runtime::RingingHub::with_database(
        epoch.clone(),
        Arc::clone(service.owners().db()),
    ));
    service.attach_ringing(hub.clone());

    let devices = Arc::new(qaqh_ringing_runtime::DeviceRegistry::new(
        service.owners().db().clone(),
    ));
    let pairings = Arc::new(Mutex::new(PairingTable::new()));
    let (shutdown, _) = watch::channel(false);

    spawn_signal_shutdown(shutdown.clone());

    {
        let service = service.clone();
        let mut shutdown_rx = shutdown.subscribe();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        let idle_secs = qaqh_config::watch::authoritative()
                            .map(|config| config.session_idle_unload_secs)
                            .unwrap_or(0);
                        if idle_secs > 0 {
                            let service = service.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let unloaded = service.unload_idle_sessions(idle_secs);
                                if !unloaded.is_empty() {
                                    log::info!(
                                        "[daemon] idle-unloaded {} session(s): {:?}",
                                        unloaded.len(),
                                        unloaded
                                    );
                                }
                            })
                            .await;
                        }

                        {
                            let service = service.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let continued = service.sweep_active_goals();
                                if !continued.is_empty() {
                                    log::info!(
                                        "[daemon] goal sweep continued {} session(s): {:?}",
                                        continued.len(),
                                        continued
                                    );
                                }
                            })
                            .await;
                        }

                        {
                            let forked = service.sweep_handoff_forks().await;
                            if !forked.is_empty() {
                                log::info!(
                                    "[daemon] handoff sweep forked {} session(s): {:?}",
                                    forked.len(),
                                    forked
                                );
                            }
                        }

                        {
                            let service = service.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let reaped = service.sweep_idle_shells();
                                if !reaped.is_empty() {
                                    log::info!(
                                        "[daemon] shell idle-reaped {} shell(s): {:?}",
                                        reaped.len(),
                                        reaped
                                    );
                                }
                            })
                            .await;
                        }
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    {
        let pending_commands = pending_commands.clone();
        let mut shutdown_rx = shutdown.subscribe();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(3));
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        pending_commands
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .warn_stale_running(
                                std::time::Duration::from_secs(30),
                                std::time::Duration::from_secs(60),
                            );
                    }
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }
    let v3_socket = crate::v3_bridge::local_ipc_path(&data_root);

    #[cfg(not(windows))]
    let _ = std::fs::remove_file(&v3_socket);
    let mut v3_listener = bind_local_ipc(&v3_socket)
        .await
        .map_err(|error| format!("bind RingingV3 local IPC {}: {error}", v3_socket.display()))?;
    let v3_config = crate::v3_server::state::ServerConfig {
        build_id: env!("QAQH_BUILD_ID").to_string(),
        server_instance_id: epoch.clone(),
        channel: daemon_channel(),
        ..Default::default()
    };
    let os_user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "local OS user identity is required for RingingV3".to_string())?;
    let v3_state = crate::v3_server::state::ServerState::new(v3_config, os_user);
    let v3_backend = crate::v3_bridge::RealBackend::new(
        service.clone(),
        Arc::clone(&v3_state),
        hub.clone(),
        pairings.clone(),
        devices,
        shutdown.clone(),
        pending_commands,
    )
    .await?;
    let v3_endpoint = crate::v3_server::endpoint::local_ipc_endpoint(
        &v3_state.config,
        v3_socket.to_string_lossy(),
    );
    if let Err(error) = crate::v3_server::endpoint::publish(&data_root, &v3_endpoint) {
        let _ = crate::v3_server::endpoint::retire(&data_root);
        let _ = std::fs::remove_file(&v3_socket);
        return Err(format!("publish daemon.endpoint: {error}"));
    }
    let v3_task = {
        let mut v3_shutdown = shutdown.subscribe();
        let v3_state = Arc::clone(&v3_state);
        let v3_backend = v3_backend.clone();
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
                    accepted = v3_listener.accept() => {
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
                            Arc::clone(&v3_state),
                            v3_backend.clone(),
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
    if let Err(error) = v3_task.await {
        log::error!("v3 local IPC task failed during shutdown: {error}");
    }
    service.shutdown().await;
    let _ = crate::v3_server::endpoint::retire(&data_root);
    let _ = std::fs::remove_file(&v3_socket);
    let _ = std::fs::remove_file(qaqh_types::platform::daemon_lock_path());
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
                        log::error!("[daemon] SIGTERM handler install failed: {error}");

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
                log::error!("[daemon] ctrl_c handler unavailable");
                return;
            }
        }
        log::info!("[daemon] termination signal received — entering graceful shutdown");
        let _ = shutdown.send(true);
    });
}

fn stringify(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn acquire_single_instance() -> Result<File, String> {
    let path = qaqh_types::platform::daemon_lock_path();
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("open daemon lock {path:?}: {e}"))?;
    file.try_lock()
        .map_err(|_| "another daemon instance is already running".to_string())?;

    writeln!(&file, "{}", std::process::id()).map_err(stringify)?;
    Ok(file)
}
