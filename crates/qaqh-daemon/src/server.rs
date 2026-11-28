use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Mutex};

use qaqh_ringing_runtime::pairing::PairingTable;
use qaqh_runtime::QaqhService;
use qaqh_v3_transport::bind_local_ipc;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// 渠道口径:`QAQH_CHANNEL` 显式指定,否则 debug=dev / release=stable。
/// main.rs 的 CLI(status/stop/todo)与 `daemon.endpoint` 校验共用同一口径。
pub(crate) fn daemon_channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

/// v4.8 P3-6:V2 HTTP/SSE/WS 与 TLS 监听面已物理退役(LAN/远端加密传输在
/// `27.0.0` 走 iroh/QUIC)。`run` 即唯一服务形态:单实例锁 → 周期清理任务 →
/// RingingV3 本地 IPC 监听循环(就绪后发布 `daemon.endpoint`,退出时清理)。
pub async fn run() -> Result<(), String> {
    let data_root = qaqh_types::platform::ensure_data_root().map_err(stringify)?;
    let _lock = acquire_single_instance()?;
    let epoch = random_hex();
    // v4.4 P1-3:SessionManager 删除——数据根目录直接进 init,
    // 身份生成与资源清理经 service.owners()。
    let service = QaqhService::init(qaqh_types::platform::data_dir());
    // v4.4 P1-3:receipt 权威进 `command_receipts`,服务库先于幂等表装配。
    let pending_commands = Arc::new(Mutex::new(qaqh_ringing_runtime::PendingCommandStore::new(
        service.owners().db().clone(),
    )));
    let hub = Arc::new(qaqh_ringing_runtime::RingingHub::with_database(
        epoch.clone(),
        Arc::clone(service.owners().db()),
    ));
    service.attach_ringing(hub.clone());
    // v4.5 P2-1b:subagent/task/goal/gitx/todo 五个工具宿主的进程级
    // `install_*_host` 装配已物理删除——`QaqhService::init` 直接把宿主束
    // 注入 registry,会话工具面在注册期显式持有 `Arc<dyn *Host>`。
    let devices = Arc::new(qaqh_ringing_runtime::DeviceRegistry::new(
        service.owners().db().clone(),
    ));
    let pairings = Arc::new(Mutex::new(PairingTable::new()));
    let (shutdown, _) = watch::channel(false);
    // Route OS signals through the same loop/process shutdown path.
    spawn_signal_shutdown(shutdown.clone());

    // E: idle 会话卸载周期任务。
    // Re-read the idle timeout every minute, then unload settled loops off the async workers.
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
                        // ADR-0018:子代理超时清扫已退役——子代理=会话,
                        // 回合预算与父同律(上下文压力 → handoff),不再有
                        // 独立墙钟断头台。
                        // ADR-0015:goal 周期扫描——DB 中 Active goal 跨 idle
                        // 卸载/daemon 存活;忙会话跳过(终态钩子负责续跑)。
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
                        // ADR-0016 切片 3:handoff fork 兜底扫描——封箱超窗
                        // (FORK_DELAY_MS) 且链头未前进的链立即补 fork,覆盖
                        // 定时任务失败/丢失与 daemon 窗口内重启。
                        {
                            let service = service.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                let forked = service.sweep_handoff_forks();
                                if !forked.is_empty() {
                                    log::info!(
                                        "[daemon] handoff sweep forked {} session(s): {:?}",
                                        forked.len(),
                                        forked
                                    );
                                }
                            })
                            .await;
                        }
                        // ADR-0028 D5:用户 shell 的 idle 回收挂在**同一条** 60s 任务里
                        //(与 goal/exec-notify/handoff 同律同址),不新造第三种生命
                        // 周期机制。判据是"无人观看且无输入活动",断联本身不杀壳。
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

    // 冻结事故(2026-09-02)P0:同一 tick 顺带巡检僵尸 receipt(accepted/running
    // 无终态),让冻结路径在 30s 内于日志可见,不再依赖人肉轮询。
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
    // 单实例锁已就位:此刻若 unix socket 残留,必属上一个 daemon 的崩溃残留,
    // 清掉再绑(bind_local_ipc 对残留路径是 Fail-Closed 的)。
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
    // 停机等待:V2 的 axum::serve graceful 被 watch 等待取代——信号/StopAck
    // 置位后统一走下方收尾。
    {
        let mut shutdown_rx = shutdown.subscribe();
        let _ = shutdown_rx.wait_for(|flag| *flag).await;
    }
    let _ = shutdown.send_replace(true);
    if let Err(error) = v3_task.await {
        log::error!("v3 local IPC task failed during shutdown: {error}");
    }
    service.shutdown();
    let _ = crate::v3_server::endpoint::retire(&data_root);
    let _ = std::fs::remove_file(&v3_socket);
    // 旧栈残留清理:上一代 daemon 写下的 daemon.json 一并收走(迁移期兼容)。
    let _ = std::fs::remove_file(qaqh_types::platform::daemon_discovery_path());
    let _ = std::fs::remove_file(qaqh_types::platform::daemon_lock_path());
    Ok(())
}

pub fn random_hex() -> String {
    // v4.5 P2-2a(plan §三.4-2):`hex::encode` 取代逐字节 format 循环。
    hex::encode(rand::random::<[u8; 32]>())
}

/// Install SIGINT/SIGTERM handlers that forward into the graceful-shutdown
/// watch channel (same path as `SystemRequest::Stop`). Without this, the
/// default OS disposition killed the daemon instantly and every un-drained
/// turn in the in-process workers was lost.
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
                        // Degrade to Ctrl+C only: park forever on this branch.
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

/// OS 级咨询锁(std `File::try_lock`:Windows `LockFileEx` / Unix `flock`)
/// 保证单实例:持有者是打开的 File 句柄,进程退出(含崩溃)时由内核释放。
/// 因此无需 pid 判活与 stale 锁接管——`WouldBlock` 即代表存在活实例。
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
    // pid 仅作诊断记录,不参与判活。
    writeln!(&file, "{}", std::process::id()).map_err(stringify)?;
    Ok(file)
}
