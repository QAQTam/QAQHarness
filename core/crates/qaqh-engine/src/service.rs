use std::sync::{Arc, OnceLock};

use qaqh_protocol::ActivityState;
use qaqh_session::SessionMeta;

use crate::actors::{InternalSessionCommand, RootDirectory};
use crate::error::{QaqhError, QaqhResult};
use qaqh_session::RingingHub;

#[derive(Clone)]
pub struct QaqhService {

    pub(crate) roots: Arc<OnceLock<Arc<RootDirectory>>>,

    pub(crate) shells: Arc<crate::shell::ShellRegistry>,
    pub(crate) hub: OnceLock<Arc<RingingHub>>,

    pub(crate) owners: Arc<qaqh_session::owner::OwnerDirectory>,

    pub(crate) siwc: OnceLock<Arc<qaqh_auth::siwc::SiwcManager>>,

    pub(crate) dsaccount: OnceLock<qaqh_auth::dsaccount::DsAccountManager>,
}

impl QaqhService {

    pub(crate) fn roots(&self) -> &Arc<RootDirectory> {
        self.roots
            .get()
            .expect("root directory assembled by QaqhService::init")
    }

    #[doc(hidden)]
    pub fn root_directory(&self) -> &Arc<RootDirectory> {
        self.roots()
    }
}

impl QaqhService {

    pub fn init(data_dir: std::path::PathBuf) -> Self {
        let mut config = qaqh_config::Config::load().unwrap_or_default();

        {
            let paths = qaqh_config::mcp_import::default_user_paths();
            if let Some(report) = qaqh_config::mcp_import::merge_external(&mut config.mcp, &paths) {
                if !report.merged.is_empty() {
                    log::info!("[mcp] external config merged: {:?}", report.merged);
                }
                for collision in &report.skipped_collisions {
                    log::info!(
                        "[mcp] external config skipped (name collision, local wins): {collision}"
                    );
                }
                for invalid in &report.skipped_invalid {
                    log::warn!("[mcp] external config skipped (invalid): {invalid}");
                }
            }
        }

        #[cfg(feature = "mcp")]
        qaqh_mcp::install_manager(qaqh_mcp::McpManager::new(config.mcp.clone()));

        #[cfg(feature = "local-exec")]
        {
            apply_exec_env_overlay(&config);
            apply_exec_shell_paths(&config);
            apply_exec_resource_guard(&config);
        }

        if tokio::runtime::Handle::try_current().is_ok() {
            #[cfg(feature = "mcp")]
            spawn_mcp_reloader();
            spawn_config_file_poller();
            #[cfg(feature = "local-exec")]
            spawn_exec_env_reloader();
        }

        let owners = Arc::new(
            match qaqh_session::owner::OwnerDirectory::open(data_dir.join("qaqh.db")) {
                Ok(owners) => owners,

                Err(error @ qaqh_session::db::DbError::UnsupportedSchema { .. }) => {
                    eprintln!("{error}");
                    std::process::exit(78);
                }
                Err(error) => panic!("open business database: {error}"),
            },
        );

        let service = Self {
            roots: Arc::new(OnceLock::new()),
            shells: Arc::new(crate::shell::ShellRegistry::new()),
            hub: OnceLock::new(),
            owners: Arc::clone(&owners),
            siwc: OnceLock::new(),
            dsaccount: OnceLock::new(),
        };

        let tool_hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);

        let trusted_folders =
            Arc::new(qaqh_tools::workspace::TrustedFolderStore::load_default());
        let directory = Arc::new(RootDirectory::new(
            Arc::clone(&owners),
            Arc::new(crate::ExecSessionManager::new()),
            trusted_folders,
            tool_hosts.clone(),
        ));
        let _ = service.roots.set(Arc::clone(&directory));

        qaqh_tools::workspace::runtime::init_tools(vec![], Arc::clone(&tool_hosts.todo));
        service
    }

    pub fn siwc(&self) -> Result<Arc<qaqh_auth::siwc::SiwcManager>, String> {
        if let Some(manager) = self.siwc.get() {
            return Ok(Arc::clone(manager));
        }
        let dir = qaqh_config_schema::platform::data_dir().join("siwc");
        let manager = Arc::new(
            qaqh_auth::siwc::SiwcManager::new(dir, qaqh_auth::siwc::SiwcConfig::default())
                .map_err(|e| e.to_string())?,
        );

        qaqh_auth::siwc::install_manager(Arc::clone(&manager));

        let _ = self.siwc.set(manager);
        self.siwc
            .get()
            .map(Arc::clone)
            .ok_or_else(|| "siwc manager unavailable".to_string())
    }

    #[doc(hidden)]
    pub fn attach_siwc(&self, manager: Arc<qaqh_auth::siwc::SiwcManager>) {

        qaqh_auth::siwc::install_manager(Arc::clone(&manager));
        let _ = self.siwc.set(manager);
    }

    pub fn dsaccount(&self) -> Result<&qaqh_auth::dsaccount::DsAccountManager, String> {
        if let Some(manager) = self.dsaccount.get() {
            return Ok(manager);
        }
        if qaqh_auth::dsaccount::manager().is_none() {
            qaqh_auth::dsaccount::install_default();
        }
        let manager = qaqh_auth::dsaccount::manager()
            .cloned()
            .ok_or_else(|| "dsaccount manager unavailable".to_string())?;
        let _ = self.dsaccount.set(manager);
        self.dsaccount
            .get()
            .ok_or_else(|| "dsaccount manager unavailable".to_string())
    }

    pub fn attach_ringing(&self, hub: Arc<RingingHub>) {
        let _ = self.hub.set(hub);
    }

    #[doc(hidden)]

    #[doc(hidden)]
    pub fn set_message_quota_limits(&self, in_flight_per_pair: u64, outbound_per_sender: u64) {
        self.roots()
            .set_message_quota_limits(in_flight_per_pair, outbound_per_sender);
    }

    pub fn owners(&self) -> &Arc<qaqh_session::owner::OwnerDirectory> {
        &self.owners
    }

    pub fn shells(&self) -> &Arc<crate::shell::ShellRegistry> {
        &self.shells
    }

    pub async fn dispatch_session_command(
        &self,
        session_id: &str,
        command: InternalSessionCommand,
    ) -> QaqhResult<()> {
        self.roots().dispatch(session_id, command).await
    }

    pub async fn broadcast_reload_config(&self) -> Vec<String> {
        self.roots().broadcast_reload_config().await
    }

    pub async fn close_session(
        &self,
        session_id: &str,
        _causation_id: Option<&str>,
    ) -> Result<(), String> {
        if self
            .session_meta(session_id)
            .is_some_and(|meta| meta.ephemeral)
        {
            let loops = self.roots().loops_for_tree(session_id)?;
            for loop_ in loops {
                loop_.abandon();
            }
            let service = self.clone();
            let owned = session_id.to_string();
            tokio::runtime::Handle::try_current()
                .map_err(|error| format!("ephemeral cleanup requires the daemon runtime: {error}"))?
                .spawn(async move {
                    if let Err(error) = service.delete_session(&owned).await {
                        log::error!("ephemeral session {owned} cleanup failed: {error}");
                    }
                });
        } else {

            let owned = session_id.to_string();
            let tree = self
                .owners
                .db()
                .read_blocking(move |conn| qaqh_session::db::sessions::session_tree(conn, &owned))
                .map_err(|error| error.to_string())?;
            for id in &tree {
                if let Err(error) = self
                    .roots()
                    .exec_sessions()
                    .shutdown_session(id)
                {
                    log::warn!("session close {id}: exec shutdown unconfirmed: {error}");
                }
            }
            self.roots().close_tree_of(session_id)?;
        }

        self.release_session_process_state(session_id);
        crate::memwatch::global().mark_session_unloaded(session_id);
        release_freed_heap_memory();
        Ok(())
    }

    fn release_session_process_state(&self, session_id: &str) {

        qaqh_tool_fs::read_image::reset_images(session_id);
    }

    pub fn unload_idle_sessions(&self, idle_secs: u64) -> Vec<String> {
        if idle_secs == 0 {
            return Vec::new();
        }

        let unloaded = self.roots().unload_idle_sessions(idle_secs);

        for session_id in &unloaded {
            self.release_session_process_state(session_id);
            crate::memwatch::global().mark_session_unloaded(session_id);
        }
        if !unloaded.is_empty() {
            release_freed_heap_memory();
        }
        unloaded
    }

    pub fn sweep_active_goals(&self) -> Vec<String> {
        self.roots().sweep_active_goals()
    }

    pub async fn sweep_handoff_forks(&self) -> Vec<String> {
        self.roots().sweep_handoff_forks().await
    }

    fn refresh_memory_components(&self) {
        let monitor = crate::memwatch::global();
        let mut component_count = 0usize;

        for component in self.roots().memory_components() {
            component_count += 1;
            monitor.update_component(component);
        }
        #[cfg(feature = "mcp")]
        {
            let mcp_connections = qaqh_mcp::manager_slot().connections();
            let mcp_name_bytes = mcp_connections
                .iter()
                .map(|connection| connection.name().len() as u64)
                .sum();
            monitor.update_component(crate::memwatch::ComponentMemory {
                name: "mcp.connections".into(),
                item_count: mcp_connections.len() as u64,
                payload_bytes: Some(mcp_name_bytes),
                heap_estimate_bytes: None,
                ..Default::default()
            });
            component_count += 1;
        }
        let images = qaqh_tool_fs::read_image::memory_stats();
        monitor.update_component(crate::memwatch::ComponentMemory {
            name: "workspace.image_registry".into(),
            item_count: images.entry_count as u64,
            payload_bytes: None,
            heap_estimate_bytes: Some(images.heap_estimate_bytes),
            ..Default::default()
        });
        component_count += 1;
        if !monitor.is_enabled() || component_count == 0 {
            monitor.mark_components_stale();
        }
    }

    pub fn diagnostics_memory_enabled(&self) -> bool {
        crate::memwatch::global().is_enabled()
    }

    pub fn diagnostics_memory_snapshot(
        &self,
        after_sequence: Option<u64>,
    ) -> Result<crate::memwatch::MemorySnapshot, String> {
        self.refresh_memory_components();
        let monitor = crate::memwatch::global();
        Ok(monitor.snapshot_since(after_sequence))
    }

    pub async fn archive_session(
        &self,
        session_id: &str,
        causation_id: Option<&str>,
    ) -> Result<(), String> {
        self.close_session(session_id, causation_id).await?;
        self.write_meta(
            session_id,
            crate::session_meta::SessionMetadataPatch {
                archived: Some(true),
                ..Default::default()
            },
        )
        .await
    }

    pub async fn resume_session(&self, session_id: &str) -> Result<(), String> {
        self.roots().ensure_loaded(session_id).await
    }

    pub async fn rename_session(&self, session_id: &str, title: &str) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("title must be a non-empty string".into());
        }
        self.write_title(session_id, title, crate::session_meta::TitleSource::User)
            .await
    }

    pub async fn unarchive_session(&self, session_id: &str) -> Result<(), String> {
        self.write_meta(
            session_id,
            crate::session_meta::SessionMetadataPatch {
                archived: Some(false),
                ..Default::default()
            },
        )
        .await?;
        self.roots().ensure_loaded(session_id).await
    }

    pub async fn shutdown(&self) {

        self.roots().shutdown_all().await;

        let shells = self.shutdown_shells();
        if shells > 0 {
            log::info!("[runtime] shutdown stopped {shells} user shell(s)");
        }
    }

    pub fn has_active_work(&self) -> bool {
        self.roots().has_active_work()
    }

    pub fn activity_snapshot(&self) -> (bool, Vec<crate::activity::SessionActivity>) {
        let activities = self.roots().activities();
        let has_active_work = activities.iter().any(|activity| {
            matches!(
                activity.state,
                ActivityState::Running | ActivityState::WaitingUser | ActivityState::Cancelling
            )
        });
        (has_active_work, activities)
    }

    pub(crate) async fn write_meta(
        &self,
        session_id: &str,
        patch: crate::session_meta::SessionMetadataPatch,
    ) -> Result<(), String> {
        crate::session_meta::patch(&self.owners, session_id, patch).await
    }

    pub(crate) fn ensure_tool_surface_mutable(&self, session_id: &str) -> Result<(), String> {
        let frozen_in_loop = self.roots().is_tool_surface_frozen(session_id);
        let has_turns = self
            .session_meta(session_id)
            .is_some_and(|meta| meta.turn_count > 0);
        if frozen_in_loop || has_turns {
            return Err(
                "tool surface is frozen after the first turn; start a new session to change tools"
                    .into(),
            );
        }
        Ok(())
    }

    pub async fn set_tool_mode(&self, session_id: &str, mode: &str) -> Result<(), String> {
        self.ensure_tool_surface_mutable(session_id)?;
        crate::service::session_ops::validate_tool_mode(mode)?;
        if mode == qaqh_tool_core::tool_mode::CUSTOM
            && self
                .session_meta(session_id)
                .is_none_or(|meta| meta.custom_tools.is_empty())
        {
            return Err("custom tool mode requires at least one tool in custom_tools".into());
        }
        let mut patch = crate::session_meta::SessionMetadataPatch::default();
        patch.tool_mode = Some(mode.to_string());
        self.write_meta(session_id, patch).await?;

        self.dispatch_session_command(session_id, InternalSessionCommand::ReloadConfig)
            .await?;
        Ok(())
    }

    pub(crate) async fn write_title(
        &self,
        session_id: &str,
        title: &str,
        source: crate::session_meta::TitleSource,
    ) -> Result<(), String> {
        crate::session_meta::set_title(&self.owners, session_id, title, source).await
    }

    pub(crate) fn session_meta(&self, session_id: &str) -> Option<qaqh_session::SessionMeta> {
        crate::session_meta::read(&self.owners, session_id)
    }

    pub async fn shell_open(
        &self,
        owner_instance_key: &str,
        params: &crate::shell::ShellOpenParams,
    ) -> Result<crate::shell::ShellView, String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let open = crate::shell::ShellOpen {
            cols: params.cols,
            rows: params.rows,
            cwd: params.cwd.clone(),
            shell: params.shell.clone(),
        };
        tokio::task::spawn_blocking(move || shells.open(&owner, open).map(Into::into))
            .await
            .map_err(|error| format!("shell open task: {error}"))?
    }

    pub async fn shell_close(
        &self,
        owner_instance_key: &str,
        shell_id: &str,
    ) -> Result<crate::shell::ShellCloseResult, String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let id = shell_id.to_string();
        let reason = tokio::task::spawn_blocking(move || shells.close(&owner, &id))
            .await
            .map_err(|error| format!("shell close task: {error}"))??;
        Ok(crate::shell::ShellCloseResult {
            shell_id: shell_id.to_string(),
            reason: reason.as_str().to_string(),
        })
    }

    pub async fn shell_list(
        &self,
        owner_instance_key: &str,
    ) -> Result<crate::shell::ShellListResult, String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let listed = tokio::task::spawn_blocking(move || shells.list(&owner))
            .await
            .map_err(|error| format!("shell list task: {error}"))?;
        Ok(crate::shell::ShellListResult {
            shells: listed.into_iter().map(Into::into).collect(),
        })
    }

    pub async fn shell_attach(
        &self,
        owner_instance_key: &str,
        shell_id: &str,
        from_offset: u64,
    ) -> Result<crate::shell::ShellAttach, String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let id = shell_id.to_string();
        tokio::task::spawn_blocking(move || shells.attach(&owner, &id, from_offset))
            .await
            .map_err(|error| format!("shell attach task: {error}"))?
    }

    pub async fn shell_stdin(
        &self,
        owner_instance_key: &str,
        shell_id: &str,
        bytes: &[u8],
    ) -> Result<usize, String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let id = shell_id.to_string();
        let bytes = bytes.to_vec();
        tokio::task::spawn_blocking(move || shells.write(&owner, &id, &bytes))
            .await
            .map_err(|error| format!("shell stdin task: {error}"))?
    }

    pub async fn shell_resize(
        &self,
        owner_instance_key: &str,
        shell_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(u16, u16), String> {
        let shells = Arc::clone(&self.shells);
        let owner = owner_instance_key.to_string();
        let id = shell_id.to_string();
        tokio::task::spawn_blocking(move || shells.resize(&owner, &id, cols, rows))
            .await
            .map_err(|error| format!("shell resize task: {error}"))?
    }

    pub fn shutdown_shells_of(&self, owner_instance_key: &str) -> usize {
        self.shells().shutdown_owner(owner_instance_key)
    }

    pub fn sweep_idle_shells(&self) -> Vec<String> {
        self.shells().sweep_idle(crate::shell::SHELL_IDLE_REAP_SECS)
    }

    pub fn shutdown_shells(&self) -> usize {
        self.shells().shutdown_all()
    }

    pub fn exec_session_owner(
        &self,
        id: &qaqh_tool_core::ExecSessionId,
    ) -> Result<Option<String>, String> {
        if let Some(owner_session_id) =
            self.roots().exec_sessions().owner_session_id(id)
        {
            return Ok(Some(owner_session_id));
        }
        let id = id.as_str().to_string();
        self.owners
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::exec_sessions::exec_session_by_id(conn, &id)
                    .map(|row| row.map(|row| row.session_id))
            })
            .map_err(|error| error.to_string())
    }

    pub fn stop_exec_session(
        &self,
        owner_session_id: &str,
        id: &qaqh_tool_core::ExecSessionId,
        reason: qaqh_protocol::ExecStopReason,
    ) -> Result<&'static str, String> {
        let manager = Arc::clone(self.roots().exec_sessions());

        let result = manager.stop(owner_session_id, id, reason);
        if result != crate::ExecSessionStopResult::NotFound {
            return Ok(match result {
                crate::ExecSessionStopResult::StopRequested => "stop_requested",
                crate::ExecSessionStopResult::AlreadyFinished => "already_finished",
                crate::ExecSessionStopResult::NotFound => unreachable!(),
            });
        }
        let id = id.as_str().to_string();
        let persisted = self
            .owners
            .db()
            .read_blocking(move |conn| {
                qaqh_session::db::exec_sessions::exec_session_by_id(conn, &id).map(|row| row.is_some())
            })
            .map_err(|error| error.to_string())?;
        Ok(if persisted {
            "already_finished"
        } else {
            "not_found"
        })
    }

    fn session_run_status(
        &self,
        loaded: bool,
        fallback: Option<ActivityState>,
        session_id: &str,
    ) -> qaqh_session::SessionRunStatus {
        if !loaded {
            return qaqh_session::SessionRunStatus::NotRunning;
        }
        let state = fallback.or_else(|| {
            self.owners
                .session_run_state(session_id)
                .ok()
                .map(|state| match state {
                    qaqh_session::owner::SessionRunState::Running => ActivityState::Running,
                    qaqh_session::owner::SessionRunState::Waiting => ActivityState::WaitingUser,
                    qaqh_session::owner::SessionRunState::Cancelling => ActivityState::Cancelling,
                    _ => ActivityState::Idle,
                })
        });

        match state {
            Some(ActivityState::Running) => qaqh_session::SessionRunStatus::Running,
            Some(ActivityState::WaitingUser) => qaqh_session::SessionRunStatus::WaitingUser,
            Some(ActivityState::Cancelling) => qaqh_session::SessionRunStatus::Cancelling,
            _ => qaqh_session::SessionRunStatus::Idle,
        }
    }

    pub(crate) fn run_state_snapshot(
        &self,
    ) -> QaqhResult<std::collections::HashMap<String, ActivityState>> {
        Ok(self.roots().run_state_snapshot())
    }

    pub fn list_sessions(
        &self,
        include_archived: bool,
    ) -> QaqhResult<Vec<qaqh_session::SessionListEntry>> {

        let running = self.run_state_snapshot()?;
        let rows = self
            .owners
            .db()
            .read_blocking(|conn| {
                qaqh_session::db::sessions::list_sessions(conn, include_archived, 256)
            })
            .map_err(QaqhError::message)?;
        let mut workspace_ids = self
            .owners
            .db()
            .read_blocking(qaqh_session::db::workspace::session_ids)
            .map_err(QaqhError::message)?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let session_id = row.session_id.clone();
            let loaded = running.contains_key(&session_id);
            let fallback = running.get(&session_id).copied();
            let status = self.session_run_status(loaded, fallback, &session_id);
            let meta = qaqh_session::SessionMeta {
                session_id: session_id.clone(),
                title: Some(row.title).filter(|title| !title.is_empty()),
                cwd: row.cwd,
                model: row.model.unwrap_or_default(),
                tool_mode: row.tool_mode.unwrap_or_default(),

                model_selection: row
                    .model_selection
                    .map(crate::session_meta::model_selection_to_types),
                settings_revision: row.settings_revision,
                turn_count: row.turn_count.max(0) as usize,
                archived: row.archived,
                ephemeral: row.ephemeral,
                created_at: (row.created_at_ms.max(0) as u64) / 1000,
                updated_at: (row.updated_at_ms.max(0) as u64) / 1000,

                handoff_from_session_id: row.handoff_from_session_id,
            backend_kind: row.backend_kind,
            acp_agent_id: row.acp_agent_id,
                created_at_ms: Some(row.created_at_ms.max(0) as u64),
                ..SessionMeta::default()
            };
            let stored_workspace_id = workspace_ids.remove(&session_id);
            let managed_cwd = meta.cwd.as_deref().is_some_and(|cwd| {
                qaqh_config_schema::platform::is_managed_session_workspace(std::path::Path::new(cwd))
            });
            let mut workspace_id = if managed_cwd {
                None
            } else {
                stored_workspace_id
            };
            if workspace_id.is_none()
                && !managed_cwd
                && !meta.ephemeral
                && let Some(cwd) = meta.cwd.as_deref()
            {
                let session = session_id.clone();
                let cwd = cwd.to_string();
                workspace_id = self
                    .owners
                    .db()
                    .write_blocking(move |conn| {
                        qaqh_session::db::workspace::attach_by_cwd(conn, &session, &cwd)
                    })
                    .map_err(QaqhError::message)?;
            }
            entries.push(qaqh_session::SessionListEntry {
                meta,
                status,
                workspace_id,
            });
        }
        Ok(entries)
    }
}

#[cfg(feature = "mcp")]
fn spawn_mcp_reloader() {
    let rx = qaqh_config::watch::subscribe();
    tokio::spawn(async move {
        reload_loop(rx, |published| async move {
            let manager = qaqh_mcp::manager_slot();
            if published.mcp == manager.config() {
                return;
            }
            let mut new_mcp = published.mcp.clone();

            let paths = qaqh_config::mcp_import::default_user_paths();
            let _ = qaqh_config::mcp_import::merge_external(&mut new_mcp, &paths);
            let report = manager.apply_config(new_mcp).await;
            log::info!(
                "[mcp] hot-reload applied (added={:?} updated={:?} removed={:?} kept={} conn)",
                report.added,
                report.updated,
                report.removed,
                report.kept.len()
            );

        })
        .await;
        log::warn!("[mcp] hot-reload watcher channel closed; exiting");
    });
}

#[cfg(any(feature = "mcp", feature = "local-exec"))]
async fn reload_loop<F, Fut>(
    mut rx: tokio::sync::watch::Receiver<Option<Arc<qaqh_config::Config>>>,
    on_publish: F,
) where
    F: Fn(Arc<qaqh_config::Config>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send,
{
    while rx.changed().await.is_ok() {
        let Some(published) = rx.borrow_and_update().clone() else {
            continue;
        };
        on_publish(published).await;
    }
}

#[cfg(feature = "local-exec")]
fn apply_exec_env_overlay(config: &qaqh_config::Config) -> bool {
    let store = qaqh_config::secrets::SecretStore::default_location();
    let mut resolved = std::collections::BTreeMap::new();
    for (key, value) in &config.exec.env {
        match qaqh_config::config::interpolate_secret_placeholders(value, |name| {
            store.load_mcp(name)
        }) {
            Ok(value) => {
                resolved.insert(key.clone(), value);
            }
            Err(error) => {
                log::warn!("[exec] env overlay 配置无效，保留旧覆盖层：{error}");
                return false;
            }
        }
    }
    qaqh_tool_exec::exec::env_overlay::apply(&resolved);
    true
}

#[cfg(feature = "local-exec")]
fn apply_exec_shell_paths(config: &qaqh_config::Config) {
    qaqh_tool_exec::exec::shell::apply_default_shell(config.exec.default_shell.as_deref());
    qaqh_tool_exec::exec::shell::apply_shell_paths(&config.exec.shell_paths);
}

#[cfg(feature = "local-exec")]
fn apply_exec_resource_guard(config: &qaqh_config::Config) {
    let guard = config.exec.resource_guard.clone().sanitized();
    qaqh_tool_exec::exec_session::resource_guard::set_process_config(
        qaqh_tool_exec::exec_session::resource_guard::ResourceGuardConfig {
            enabled: guard.enabled,
            memory_high_bytes: guard.memory_high_bytes,
            memory_max_bytes: guard.memory_max_bytes,
            memory_swap_max_bytes: guard.memory_swap_max_bytes,
            cpu_quota_percent: guard.cpu_quota_percent,
            oom_score_adj: guard.oom_score_adj,
        },
    );
}

#[cfg(feature = "local-exec")]
fn spawn_exec_env_reloader() {
    let rx = qaqh_config::watch::subscribe();
    tokio::spawn(async move {
        reload_loop(rx, |published| async move {

            let env_keys = published.exec.env.len();
            let for_guard = published.clone();
            let applied = tokio::task::spawn_blocking(move || apply_exec_env_overlay(&published))
                .await
                .expect("exec env overlay task must not panic");
            if applied {
                log::info!("[exec] env overlay hot-reload applied ({env_keys} keys)");
            }

            apply_exec_shell_paths(&for_guard);
            apply_exec_resource_guard(&for_guard);
        })
        .await;
        log::warn!("[exec] env-overlay watcher channel closed; exiting");
    });
}

fn spawn_config_file_poller() {
    const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1500);
    tokio::spawn(async move {
        let path = qaqh_config_schema::ConfigStore::default_location()
            .path()
            .to_path_buf();
        let mut last_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;

            let check_path = path.clone();
            let previous_mtime = last_mtime;
            let (mtime, reloaded) = tokio::task::spawn_blocking(move || {
                let mtime = std::fs::metadata(&check_path)
                    .and_then(|m| m.modified())
                    .ok();
                let reloaded = mtime.is_some()
                    && mtime != previous_mtime
                    && qaqh_config::watch::reload_from_disk();
                (mtime, reloaded)
            })
            .await
            .expect("config poll task must not panic");
            if reloaded {
                log::info!(
                    "[config] file change detected ({}); reloaded",
                    path.display()
                );
            } else if mtime.is_none() && last_mtime.is_some() {

                log::warn!("[config] config file missing ({}); waiting", path.display());
            }
            last_mtime = mtime;
        }
    });
}

pub(crate) fn session_canonical_cwd(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
    requested: Option<&str>,
) -> Result<String, String> {

    let requested = requested
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty() && *cwd != ".");
    if let Some(requested) = requested {
        let path = std::path::PathBuf::from(requested);
        let path = std::fs::canonicalize(&path)
            .map(normalize_workspace_path)
            .map_err(|error| {
                format!(
                    "session workspace does not exist: {} ({error})",
                    path.display()
                )
            })?;
        if !path.is_dir() {
            return Err(format!(
                "session workspace is not a directory: {}",
                path.display()
            ));
        }
        return Ok(path.to_string_lossy().into_owned());
    }
    let bound = crate::registry::spawn::session_cwd(owners, session_id);
    let cwd = match bound {

        Some(cwd) => {
            let path = std::path::PathBuf::from(&cwd);
            if !path.is_dir() {
                if !qaqh_config_schema::platform::is_managed_session_workspace(&path) {
                    return Err(format!(
                        "session workspace does not exist: {}",
                        path.display()
                    ));
                }
                std::fs::create_dir_all(&path).map_err(|error| {
                    format!("create session workspace {}: {error}", path.display())
                })?;
            }
            cwd
        }

        None => {
            let path = qaqh_config_schema::platform::default_session_workspace_dir(session_id);
            std::fs::create_dir_all(&path).map_err(|error| {
                format!(
                    "create default session workspace {}: {error}",
                    path.display()
                )
            })?;
            path.to_string_lossy().into_owned()
        }
    };
    Ok(cwd)
}

pub(crate) fn normalize_workspace_path(path: std::path::PathBuf) -> std::path::PathBuf {

    qaqh_config_schema::platform::unc_to_legacy(&qaqh_config_schema::platform::strip_verbatim(&path))
}

pub mod accounts;
pub mod providers;

pub(crate) mod common;
pub(crate) mod config_ops;
pub mod fs_allowlist;
pub(crate) mod goal;
pub(crate) mod session_ops;

use self::common::release_freed_heap_memory;

#[cfg(test)]
mod shell_lock_tests;
#[cfg(test)]
mod tool_mode_tests {
    use super::session_ops::{optional_tool_mode, validate_tool_mode};

    #[test]
    fn optional_tool_mode_defaults_to_none() {
        assert_eq!(optional_tool_mode(None, &[]).unwrap(), None);
    }

    #[test]
    fn optional_tool_mode_rejects_deprecated_minimal_dsh() {

        assert!(optional_tool_mode(Some("minimal:dsh"), &[]).is_err());
    }

    #[test]
    fn optional_tool_mode_rejects_unknown_values() {
        assert!(optional_tool_mode(Some("turbo"), &[]).is_err());
    }

    #[test]
    fn optional_tool_mode_custom_requires_tools() {
        assert!(optional_tool_mode(Some("custom"), &[]).is_err());
        let (mode, tools) = optional_tool_mode(Some("custom"), &["exec".to_string()])
            .unwrap()
            .unwrap();
        assert_eq!(mode, "custom");
        assert_eq!(tools, vec!["exec"]);
    }

    #[test]
    fn validate_tool_mode_accepts_all_known_presets() {
        for mode in qaqh_tool_core::KNOWN_MODES {
            assert!(validate_tool_mode(mode).is_ok(), "{mode}");
        }
        assert!(validate_tool_mode("turbo").is_err());
    }
}

#[cfg(test)]
mod reload_loop_tests {
    use std::{sync::Arc, time::Duration};

    use qaqh_config::Config;

    use super::reload_loop;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_publish_after_subscribe_is_observed() {
        let (tx, _bootstrap) = tokio::sync::watch::channel::<Option<Arc<Config>>>(None);

        tx.send(Some(Arc::new(Config {
            context_length: 1,
            ..Default::default()
        })))
        .unwrap();
        let rx = tx.subscribe();

        let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
        let handle = tokio::spawn(reload_loop(rx, move |published| {
            let seen_tx = seen_tx.clone();
            async move {
                let _ = seen_tx.send(published.context_length);
            }
        }));

        assert!(
            tokio::time::timeout(Duration::from_millis(150), seen_rx.recv())
                .await
                .is_err(),
            "订阅前的快照不得触发 apply"
        );

        tx.send(Some(Arc::new(Config {
            context_length: 4242,
            ..Default::default()
        })))
        .unwrap();
        let seen = tokio::time::timeout(Duration::from_secs(5), seen_rx.recv())
            .await
            .expect("首次变更被吞：reloader 未观察到订阅后的第一次发布")
            .expect("seen 通道未关闭");
        assert_eq!(seen, 4242);
        handle.abort();
    }
}

#[cfg(test)]
mod exec_env_overlay_tests {
    use super::apply_exec_env_overlay;

    #[test]
    fn exec_env_overlay_resolves_placeholders_and_keeps_old_on_failure() {
        let _guard = crate::test_env::ENV_LOCK.blocking_lock();
        let root = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("QAQH_DATA_DIR");

        unsafe { std::env::set_var("QAQH_DATA_DIR", root.path().join(".qaqh")) };

        let secrets = qaqh_config::secrets::SecretStore::default_location();
        secrets
            .set_mcp("demo_key", "s3cret-value")
            .expect("set mcp secret");

        let mut config = qaqh_config::Config::default();
        config
            .exec
            .env
            .insert("TOKEN".to_string(), "Bearer ${secret:demo_key}".to_string());
        assert!(apply_exec_env_overlay(&config), "apply must succeed");
        assert_eq!(
            qaqh_tool_exec::exec::env_overlay::snapshot(),
            vec![("TOKEN".to_string(), "Bearer s3cret-value".to_string())]
        );

        let mut broken = qaqh_config::Config::default();
        broken
            .exec
            .env
            .insert("TOKEN".to_string(), "${secret:missing_key}".to_string());
        assert!(!apply_exec_env_overlay(&broken), "missing secret must fail");
        assert_eq!(
            qaqh_tool_exec::exec::env_overlay::snapshot(),
            vec![("TOKEN".to_string(), "Bearer s3cret-value".to_string())]
        );

        qaqh_tool_exec::exec::env_overlay::apply(&std::collections::BTreeMap::new());
        match previous {
            Some(value) => unsafe {

                std::env::set_var("QAQH_DATA_DIR", value)
            },
            None => unsafe {

                std::env::remove_var("QAQH_DATA_DIR")
            },
        }
    }
}

#[cfg(test)]
mod archive_tests {
    #[tokio::test]
    async fn archive_and_unarchive_persist_and_fail_closed() {
        let _env_guard = crate::test_env::ENV_LOCK.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev_data_dir = std::env::var_os("QAQH_DATA_DIR");
        let prev_home = std::env::var_os("HOME");

        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
            std::env::set_var("HOME", tmp.path());
        }
        let service = crate::QaqhService::init(qaqh_config_schema::platform::data_dir());

        let revision = service
            .provider_catalog()
            .expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        let _ = service
            .provider_upsert(
                "archive-test-provider",
                &crate::service::providers::ProviderUpsertDto {
                    name: "Archive Test".into(),
                    base_url: "http://127.0.0.1:9".into(),
                    wire: qaqh_config_schema::provider::Wire::Responses,
                    credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                    api_key: crate::service::providers::SecretWrite::Set(
                        "sk-archive-test".into(),
                    ),
                    headers: Default::default(),
                    compat: None,
                },
                Some(revision),
            )
            .await
            .expect("upsert provider");
        let rev = service.provider_catalog().expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        service
            .provider_model_upsert(
                "archive-test-provider",
                "archive-test-model",
                Some(rev),
                qaqh_config_schema::profile::ModelDef::default(),
            )
            .await
            .expect("upsert model");
        let rev = service.provider_catalog().expect("catalog")["revision"]
            .as_u64()
            .expect("revision");
        service
            .set_default_model_selection(
                Some(rev),
                qaqh_config_schema::profile::ModelSelection {
                    provider_id: "archive-test-provider".into(),
                    model_id: "archive-test-model".into(),
                    options: Default::default(),
                },
            )
            .await
            .expect("set default model selection");

        let workdir = tempfile::tempdir().expect("workdir");
        let session_id = service
            .create_session_command(
                Some(workdir.path().to_string_lossy().into_owned()),
                Some("archive test".into()),
                None,
                None,
                None,
                None,
            )
            .await
            .expect("create session");
        let sid = session_id.as_str().to_string();

        service
            .archive_session(&sid, None)
            .await
            .expect("archive_session must succeed");
        let meta = service.session_meta(&sid).expect("session meta exists");
        assert!(meta.archived, "DB archived must be true after archive_session");
        assert!(
            !service
                .list_sessions(false)
                .expect("list active")
                .iter()
                .any(|e| e.meta.session_id == sid)
        );
        assert!(
            service
                .list_sessions(true)
                .expect("list all")
                .iter()
                .any(|e| e.meta.session_id == sid && e.meta.archived)
        );

        service
            .unarchive_session(&sid)
            .await
            .expect("unarchive_session must succeed");
        let meta = service.session_meta(&sid).expect("session meta exists");
        assert!(
            !meta.archived,
            "DB archived must be false after unarchive_session"
        );
        assert!(
            service
                .list_sessions(false)
                .expect("list active after unarchive")
                .iter()
                .any(|e| e.meta.session_id == sid && !e.meta.archived)
        );

        assert!(
            service
                .archive_session("01JNONEXISTENTARCHIVE00000", None)
                .await
                .is_err()
        );
        assert!(
            service
                .unarchive_session("01JNONEXISTENTARCHIVE00000")
                .await
                .is_err()
        );

        service
            .delete_session(&sid)
            .await
            .expect("delete_session on loaded session must complete");

        #[allow(unsafe_code)]
        unsafe {
            match prev_data_dir {
                Some(v) => std::env::set_var("QAQH_DATA_DIR", v),
                None => std::env::remove_var("QAQH_DATA_DIR"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}
