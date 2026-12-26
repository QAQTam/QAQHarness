use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::sync::{Arc, Mutex};

use qaqh_engine::QaqhService;
use qaqh_session::RingingHub;
use qaqh_transport::{LocalIpcListener, bind_local_ipc};
use tokio::sync::watch;

use crate::ringing_state::pairing::PairingTable;
use crate::ringing_state::{DeviceRegistry, PendingCommandStore};
use crate::v3_bridge::RealBackend;
use crate::v3_server::state::{ServerConfig, ServerState};

pub mod local;
pub(crate) mod probe;

pub struct BootOptions {
    pub channel: String,
    pub session_idle_sweep: bool,
    pub auto_sandbox_preflight: bool,
    pub own_data_root: bool,
    pub data_root: Option<std::path::PathBuf>,
    pub os_user: Option<String>,
}

impl BootOptions {
    pub fn serve() -> Self {
        Self {
            channel: daemon_channel(),
            session_idle_sweep: true,
            auto_sandbox_preflight: true,
            own_data_root: true,
            data_root: None,
            os_user: None,
        }
    }

    pub fn embedded() -> Self {
        Self {
            channel: daemon_channel(),
            session_idle_sweep: false,
            auto_sandbox_preflight: false,
            own_data_root: true,
            data_root: None,
            os_user: None,
        }
    }
}

pub struct CoreRuntime {
    service: QaqhService,
    state: Arc<ServerState>,
    backend: RealBackend,
    hub: Arc<RingingHub>,
    mesh: Arc<crate::mesh::MeshCoordinator>,
    shutdown: watch::Sender<bool>,
    data_root: std::path::PathBuf,
    _lock: Option<File>,
    _pin: Option<qaqh_config_schema::platform::DataRootOverride>,
}

impl CoreRuntime {
    pub async fn boot(options: BootOptions) -> Result<Arc<Self>, String> {
        let pin = match options.data_root.as_ref() {
            Some(root) => Some(qaqh_config_schema::platform::push_data_root(root)?),
            None => None,
        };
        let data_root = qaqh_config_schema::platform::ensure_data_root().map_err(stringify)?;
        let lock = if options.own_data_root {
            Some(acquire_single_instance()?)
        } else {
            None
        };
        let epoch = crate::server::random_hex();
        let service = QaqhService::init(qaqh_config_schema::platform::data_dir());
        let pending_commands = Arc::new(Mutex::new(PendingCommandStore::new(
            service.owners().db().clone(),
        )));
        let hub = Arc::new(RingingHub::with_database(
            epoch.clone(),
            Arc::clone(service.owners().db()),
        ));
        service.attach_ringing(hub.clone());
        let devices = Arc::new(DeviceRegistry::new(service.owners().db().clone()));
        let pairings = Arc::new(Mutex::new(PairingTable::new()));
        let (shutdown, _) = watch::channel(false);
        let config = ServerConfig {
            build_id: env!("QAQH_BUILD_ID").to_string(),
            server_instance_id: epoch,
            channel: options.channel,
            ..Default::default()
        };
        let os_user = match options.os_user {
            Some(user) if !user.trim().is_empty() => user.trim().to_string(),
            _ => local_os_user()?,
        };
        let state = ServerState::new(config, os_user);
        let backend = RealBackend::new(
            service.clone(),
            Arc::clone(&state),
            Arc::clone(&hub),
            pairings,
            devices,
            shutdown.clone(),
            pending_commands,
        )
        .await?;
        let runtime = Arc::new(Self {
            service,
            state,
            backend,
            hub,
            mesh: Arc::new(crate::mesh::MeshCoordinator::new()),
            shutdown,
            data_root,
            _lock: lock,
            _pin: pin,
        });
        if options.session_idle_sweep {
            runtime.spawn_maintenance();
        }
        if options.auto_sandbox_preflight {
            tokio::task::spawn_blocking(|| {
                #[cfg(windows)]
                match qaqh_sandbox::win_iso::recover_orphans_on_startup() {
                    Ok(report) if !report.recovered_users.is_empty() || report.revoked_acls > 0 => {
                        log::info!(
                            "[core] recovered {} orphan AgentUser(s), revoked {} ACL(s), warnings={:?}",
                            report.recovered_users.len(),
                            report.revoked_acls,
                            report.warnings
                        );
                    }
                    Ok(_) => {}
                    Err(err) => log::warn!(
                        "[core] startup IsolationSession orphan recovery skipped/failed: {err}"
                    ),
                }
                match qaqh_sandbox::preflight::start_auto_if_interactive() {
                    Some(report) => log::info!(
                        "[core] cold-start sandbox preflight triggered (run_id={}, state={:?})",
                        report.run_id,
                        report.state
                    ),
                    None => log::info!(
                        "[core] cold-start sandbox preflight skipped (non-interactive session)"
                    ),
                }
            });
        }
        Ok(runtime)
    }

    pub fn service(&self) -> &QaqhService {
        &self.service
    }

    pub(crate) fn state(&self) -> &Arc<ServerState> {
        &self.state
    }

    pub(crate) fn backend(&self) -> &RealBackend {
        &self.backend
    }

    pub fn hub(&self) -> &Arc<RingingHub> {
        &self.hub
    }

    pub fn mesh(&self) -> &Arc<crate::mesh::MeshCoordinator> {
        &self.mesh
    }

    pub fn data_root(&self) -> &std::path::Path {
        &self.data_root
    }

    pub fn shutdown_token(&self) -> watch::Sender<bool> {
        self.shutdown.clone()
    }

    pub fn endpoint_path(&self) -> String {
        crate::v3_bridge::local_ipc_path(&self.data_root)
            .to_string_lossy()
            .into_owned()
    }

    pub async fn bind_endpoint(&self) -> Result<LocalIpcListener, String> {
        let socket = crate::v3_bridge::local_ipc_path(&self.data_root);
        #[cfg(not(windows))]
        let _ = std::fs::remove_file(&socket);
        bind_local_ipc(&socket)
            .await
            .map_err(|error| format!("bind RingingV3 local IPC {}: {error}", socket.display()))
    }

    pub async fn shutdown(&self) {
        let _ = self.shutdown.send_replace(true);
        self.service.shutdown().await;
        #[cfg(all(windows, feature = "local-exec"))]
        {
            let _ = tokio::task::spawn_blocking(
                qaqh_tools::process::exec_session::iso_pty_session::evict_all,
            )
            .await;
        }
    }

    pub fn retire_endpoint(&self) {
        let _ = crate::v3_server::endpoint::retire(&self.data_root);
        let socket = crate::v3_bridge::local_ipc_path(&self.data_root);
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_file(qaqh_config_schema::platform::daemon_lock_path());
    }

    fn spawn_maintenance(self: &Arc<Self>) {
        let service = self.service.clone();
        let mut shutdown_rx = self.shutdown.subscribe();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = interval.tick() => sweep_once(&service).await,
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }
}

async fn sweep_once(service: &QaqhService) {
    let idle_secs = qaqh_config::watch::authoritative()
        .map(|config| config.session_idle_unload_secs)
        .unwrap_or(0);
    if idle_secs > 0 {
        let service = service.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let unloaded = service.unload_idle_sessions(idle_secs);
            if !unloaded.is_empty() {
                log::info!(
                    "[core] idle-unloaded {} session(s): {:?}",
                    unloaded.len(),
                    unloaded
                );
            }
        })
        .await;
    }
    let goal_service = service.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let continued = goal_service.sweep_active_goals();
        if !continued.is_empty() {
            log::info!(
                "[core] goal sweep continued {} session(s): {:?}",
                continued.len(),
                continued
            );
        }
    })
    .await;
    let db = service.owners().db().clone();
    let _ = tokio::task::spawn_blocking(move || {
        if let Err(error) =
            db.write_blocking(|conn| qaqh_session::db::maintenance::shrink_memory(conn))
        {
            log::warn!("[memory] sqlite shrink_memory: {error}");
        }
        crate::reclaim_idle_heap();
    })
    .await;
    let forked = service.sweep_handoff_forks().await;
    if !forked.is_empty() {
        log::info!(
            "[core] handoff sweep forked {} session(s): {:?}",
            forked.len(),
            forked
        );
    }
    let service = service.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let reaped = service.sweep_idle_shells();
        if !reaped.is_empty() {
            log::info!(
                "[core] shell idle-reaped {} shell(s): {:?}",
                reaped.len(),
                reaped
            );
        }
    })
    .await;
}

pub(crate) fn daemon_channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

pub(crate) fn local_os_user() -> Result<String, String> {
    std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "local OS user identity is required for RingingV3".to_string())
}

#[cfg(test)]
mod boot_options_tests {
    use super::BootOptions;

    #[test]
    fn serve_enables_cold_start_sandbox_preflight_and_embedded_keeps_it_off() {
        assert!(BootOptions::serve().auto_sandbox_preflight);
        assert!(!BootOptions::embedded().auto_sandbox_preflight);
    }
}

fn stringify(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn acquire_single_instance() -> Result<File, String> {
    let path = qaqh_config_schema::platform::daemon_lock_path();
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("open core lock {path:?}: {e}"))?;
    file.try_lock()
        .map_err(|_| "another qaqh core is already running on this data root".to_string())?;
    writeln!(&file, "{}", std::process::id()).map_err(stringify)?;
    Ok(file)
}
