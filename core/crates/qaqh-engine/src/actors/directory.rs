
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::actors::command::InternalSessionCommand;
use crate::actors::root_actor::{self, RootHandle, SubagentSpawnRequest};
use crate::actors::TreeRegistryLock;
use crate::error::{QaqhError, QaqhResult};
use crate::registry::AgentRegistry;

pub struct RootDirectory {
    roots: RwLock<HashMap<qaqh_protocol::SessionId, RootHandle>>,
    pub(crate) owners: Arc<qaqh_session::owner::OwnerDirectory>,
    pub(crate) exec_sessions: Arc<crate::ExecSessionManager>,
    pub(crate) trusted_folders: Arc<qaqh_tools::workspace::TrustedFolderStore>,
    pub(crate) tool_hosts: Arc<crate::tool_hosts::SessionToolHosts>,
}

impl RootDirectory {
    pub(crate) fn new(
        owners: Arc<qaqh_session::owner::OwnerDirectory>,
        exec_sessions: Arc<crate::ExecSessionManager>,
        trusted_folders: Arc<qaqh_tools::workspace::TrustedFolderStore>,
        tool_hosts: Arc<crate::tool_hosts::SessionToolHosts>,
    ) -> Self {
        Self {
            roots: RwLock::new(HashMap::new()),
            owners,
            exec_sessions,
            trusted_folders,
            tool_hosts,
        }
    }

    pub(crate) fn owners(&self) -> &Arc<qaqh_session::owner::OwnerDirectory> {
        &self.owners
    }

    pub(crate) fn exec_sessions(&self) -> &Arc<crate::ExecSessionManager> {
        &self.exec_sessions
    }

    pub(crate) fn all_trees(&self) -> Vec<(RootHandle, Arc<TreeRegistryLock>)> {
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots
            .values()
            .map(|handle| {
                let tree = handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .tree
                    .clone();
                (handle.clone(), tree)
            })
            .collect()
    }

    pub(crate) fn detach_root(&self, root_id: &qaqh_protocol::SessionId) {
        self.roots
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(root_id);
    }

    fn has_tree(&self, root: &str) -> bool {
        let Ok(root_id) = qaqh_protocol::SessionId::new(root) else {
            return false;
        };
        self.roots
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&root_id)
    }

    pub(crate) fn root_of(&self, session_id: &str) -> QaqhResult<String> {
        if self.has_tree(session_id) {
            return Ok(session_id.to_string());
        }
        let mut current = session_id.to_string();
        let mut seen = std::collections::HashSet::new();
        while seen.insert(current.clone()) {
            let parent = self
                .owners
                .session_parent(&current)
                .map_err(|error| QaqhError::message(format!("parent lookup for {current}: {error}")))?;
            match parent {
                Some(parent) => current = parent,
                None => return Ok(current),
            }
        }
        Err(QaqhError::message(format!(
            "session lineage cycle at {session_id}"
        )))
    }

    pub(crate) fn ensure_tree(self: &Arc<Self>, root_session_id: &str) -> QaqhResult<RootHandle> {
        let root_id = qaqh_protocol::SessionId::new(root_session_id)
            .map_err(|error| QaqhError::invalid(format!("root session id {root_session_id}: {error}")))?;
        let mut roots = self.roots.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(handle) = roots.get(&root_id) {
            return Ok(handle.clone());
        }
        let registry = Arc::new(TreeRegistryLock::new(AgentRegistry::new_for_tree(
            root_session_id.to_string(),
            Arc::clone(&self.owners),
            Arc::clone(&self.exec_sessions),
            Arc::clone(&self.trusted_folders),
            Some(Arc::clone(&self.tool_hosts)),
        )));
        registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_directory(Arc::clone(self));
        let (handle, rx) = RootHandle::new(root_id.clone(), Arc::clone(&registry));

        let router = build_terminal_router(Arc::clone(self), handle.clone());
        registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_terminal_router(Some(router));
        roots.insert(root_id, handle.clone());
        drop(roots);
        tokio::runtime::Handle::current().spawn(root_actor::run(
            handle.clone(),
            Arc::clone(&registry),
            rx,
        ));
        root_actor::refresh_activity(&handle, &registry);
        log::info!("[root-directory] ensured root tree actor for {root_session_id}");
        Ok(handle)
    }

    fn handle_for(self: &Arc<Self>, session_id: &str) -> QaqhResult<(RootHandle, Arc<TreeRegistryLock>)> {
        let root = self.root_of(session_id)?;
        let handle = self.ensure_tree(&root)?;
        let tree = handle
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tree
            .clone();
        Ok((handle, tree))
    }

    fn existing_tree_of(self: &Arc<Self>, session_id: &str) -> Option<(RootHandle, Arc<TreeRegistryLock>)> {
        let root = match self.root_of(session_id) {
            Ok(root) => root,
            Err(_) => return None,
        };
        let root_id = qaqh_protocol::SessionId::new(root).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handle = roots.get(&root_id)?.clone();
        drop(roots);
        let tree = handle
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tree
            .clone();
        Some((handle, tree))
    }

    pub(crate) fn with_tree<R>(
        self: &Arc<Self>,
        session_id: &str,
        f: impl FnOnce(&mut AgentRegistry) -> R,
    ) -> QaqhResult<R> {
        let (handle, tree) = self.handle_for(session_id)?;
        let result = f(&mut tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        root_actor::refresh_activity(&handle, &tree);
        Ok(result)
    }

    pub(crate) fn with_tree_read<R>(
        self: &Arc<Self>,
        session_id: &str,
        f: impl FnOnce(&AgentRegistry) -> R,
    ) -> QaqhResult<R> {
        let (_, tree) = self.handle_for(session_id)?;
        let guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(f(&guard))
    }

    #[doc(hidden)]
    pub fn tree_registry(&self, root_session_id: &str) -> Option<Arc<TreeRegistryLock>> {
        let root_id = qaqh_protocol::SessionId::new(root_session_id).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots.get(&root_id).map(|handle| {
            handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tree
                .clone()
        })
    }

    pub(crate) fn tree_handle(&self, root_session_id: &str) -> Option<crate::actors::RootHandle> {
        let root_id = qaqh_protocol::SessionId::new(root_session_id).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots.get(&root_id).cloned()
    }

    pub(crate) async fn dispatch(
        self: &Arc<Self>,
        session_id: &str,
        command: InternalSessionCommand,
    ) -> QaqhResult<()> {
        let root = self.root_of(session_id)?;
        if !self.has_tree(&root) {
            let cold_ok = matches!(
                command,
                InternalSessionCommand::SendInput(_)
                    | InternalSessionCommand::Truncate { .. }
                    | InternalSessionCommand::ReloadConfig
                    | InternalSessionCommand::CancelTurn { .. }
            );
            if !cold_ok {
                let exists = self
                    .owners
                    .db()
                    .read_blocking({
                        let root = root.clone();
                        move |conn| qaqh_session::db::sessions::session_exists(conn, &root)
                    })
                    .map_err(|error| QaqhError::message(format!("session lookup: {error}")))?;
                if !exists {
                    return Err(QaqhError::not_found(format!(
                        "session {session_id} is not loaded"
                    )));
                }
            }
        }
        self.ensure_tree(&root)?
            .dispatch(session_id, command)
            .await
    }

    pub(crate) async fn ensure_loaded(self: &Arc<Self>, session_id: &str) -> Result<(), String> {
        let root = self.root_of(session_id)?;
        self.ensure_tree(&root)
            .map_err(|error| error.to_string())?
            .ensure_loaded(session_id)
            .await
    }

    pub(crate) async fn spawn_subagent(
        self: &Arc<Self>,
        parent_session_id: &str,
        requested_name: &str,
        tools: &[String],
        selection: Option<&qaqh_config_schema::provider::ModelSelection>,
        workspace: Option<&str>,
        fork: bool,
        interaction_policy: qaqh_protocol::InteractionPolicy,
    ) -> QaqhResult<crate::registry::SpawnedSubagentInfo> {
        let root = self.root_of(parent_session_id)?;
        self.ensure_tree(&root)?
            .spawn_subagent(SubagentSpawnRequest {
                parent_session_id: parent_session_id.to_string(),
                requested_name: requested_name.to_string(),
                tools: tools.to_vec(),
                selection: selection.cloned(),
                workspace: workspace
                    .filter(|workspace| !workspace.is_empty() && *workspace != ".")
                    .map(str::to_string),
                ephemeral: false,
                fork,
                interaction_policy,
            })
            .await
    }

    #[allow(dead_code)]
    pub(crate) async fn unload_tree_of(self: &Arc<Self>, root_session_id: &str) -> QaqhResult<()> {
        let root = self.root_of(root_session_id)?;
        self.ensure_tree(&root)?.unload_tree().await;
        Ok(())
    }

    pub(crate) async fn broadcast_reload_config(self: &Arc<Self>) -> Vec<String> {
        let mut failed = Vec::new();
        for (handle, _) in self.all_trees() {
            for session_id in handle.loaded_sessions() {
                if let Err(error) = self
                    .dispatch(&session_id, InternalSessionCommand::ReloadConfig)
                    .await
                {
                    failed.push(format!("{session_id}: {error}"));
                }
            }
        }
        failed
    }

    pub(crate) fn activities(&self) -> Vec<crate::activity::SessionActivity> {
        let now = crate::registry::unix_ms().max(0) as u64;
        let mut out = Vec::new();
        for (handle, _) in self.all_trees() {
            let snapshot = handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let cells = handle
                .cells
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (session_id, entry) in &snapshot.sessions {
                if let Some(cell) = cells.get(session_id) {

                    out.push(crate::activity::SessionActivity {
                        session_id: session_id.clone(),
                        state: cell.state.clone(),
                        turn_id: cell.turn_id.clone(),
                        seq: cell.seq,
                        updated_at: cell.updated_at_ms,
                    });
                    continue;
                }

                let loop_ = &entry.loop_;
                let state = if loop_.waiting_user() {
                    qaqh_protocol::ActivityState::WaitingUser
                } else {
                    match loop_.activity_state() {
                        qaqh_protocol::ActivityState::Running => {
                            qaqh_protocol::ActivityState::Running
                        }
                        qaqh_protocol::ActivityState::WaitingUser => {
                            qaqh_protocol::ActivityState::WaitingUser
                        }
                        qaqh_protocol::ActivityState::Cancelling => {
                            qaqh_protocol::ActivityState::Cancelling
                        }
                        _ => qaqh_protocol::ActivityState::Idle,
                    }
                };
                out.push(crate::activity::SessionActivity {
                    session_id: session_id.clone(),
                    state,
                    turn_id: loop_.active_turn(),
                    seq: 0,
                    updated_at: now,
                });
            }
        }
        out
    }

    pub(crate) fn run_state_snapshot(
        &self,
    ) -> HashMap<String, qaqh_protocol::ActivityState> {
        self.activities()
            .into_iter()
            .map(|activity| (activity.session_id, activity.state))
            .collect()
    }

    pub(crate) fn is_loaded(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .contains_key(session_id)
            })
    }

    pub(crate) fn is_tool_surface_frozen(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .get(session_id)
                    .is_some_and(|entry| entry.loop_.is_tool_surface_frozen())
            })
    }

    pub(crate) fn has_active_work(&self) -> bool {
        self.activities().iter().any(|activity| {
            matches!(
                activity.state,
                qaqh_protocol::ActivityState::Running
                    | qaqh_protocol::ActivityState::WaitingUser
                    | qaqh_protocol::ActivityState::Cancelling
            )
        })
    }

    pub(crate) fn session_is_busy(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .get(session_id)
                    .is_some_and(|entry| {
                        entry.loop_.activity_state() != qaqh_protocol::ActivityState::Idle
                            || entry.loop_.pending_inputs() > 0
                    })
            })
    }

    pub(crate) fn memory_components(&self) -> Vec<crate::memwatch::ComponentMemory> {
        let mut merged: Vec<crate::memwatch::ComponentMemory> = Vec::new();
        for (_, tree) in self.all_trees() {
            let components = tree
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .memory_components();
            if merged.is_empty() {
                merged = components;
                continue;
            }
            for (slot, component) in merged.iter_mut().zip(components) {
                slot.item_count += component.item_count;
                slot.payload_bytes = match (slot.payload_bytes, component.payload_bytes) {
                    (Some(a), Some(b)) => Some(a.saturating_add(b)),
                    (a, b) => a.or(b),
                };
                slot.heap_estimate_bytes =
                    match (slot.heap_estimate_bytes, component.heap_estimate_bytes) {
                        (Some(a), Some(b)) => Some(a.saturating_add(b)),
                        (a, b) => a.or(b),
                    };
            }
        }
        merged
    }
}

fn build_terminal_router(
    directory: Arc<RootDirectory>,
    handle: RootHandle,
) -> crate::session_loop::TurnTerminalPort {
    Arc::new(move |notice| {
        crate::handoff_fork_schedule::schedule_after_terminal(&directory, &notice.session_id);
        handle.notify_terminal(notice);
    })
}
