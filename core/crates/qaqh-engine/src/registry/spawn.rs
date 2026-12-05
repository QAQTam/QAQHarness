
use super::*;

use crate::error::{QaqhError, QaqhResult};

pub(crate) fn session_cwd(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Option<String> {
    let owned = session_id.to_string();
    owners
        .db()
        .read_blocking(move |conn| qaqh_session::db::sessions::session_row(conn, &owned))
        .ok()
        .flatten()
        .and_then(|row| row.cwd)
        .filter(|cwd| !cwd.is_empty() && cwd != ".")
}

pub(crate) fn workspace_resolver(
    owners: std::sync::Arc<qaqh_session::owner::OwnerDirectory>,
) -> crate::session_loop::WorkspaceResolver {
    std::sync::Arc::new(move |session_id: &str| ensure_session_workspace(&owners, session_id).ok())
}

pub(crate) fn ensure_session_workspace(
    owners: &qaqh_session::owner::OwnerDirectory,
    session_id: &str,
) -> Result<std::path::PathBuf, String> {
    let bound = session_cwd(owners, session_id);
    match bound {
        Some(cwd) => {
            let path = std::path::PathBuf::from(cwd);
            if !path.is_dir() {
                if !qaqh_config::platform::is_managed_session_workspace(&path) {
                    return Err(format!(
                        "session workspace does not exist: {}",
                        path.display()
                    ));
                }
                std::fs::create_dir_all(&path).map_err(|error| {
                    format!("create session workspace {}: {error}", path.display())
                })?;
            }

            #[cfg(feature = "gitx")]
            match qaqh_gitx::WorktreeManager::new(&path).record_for_session(session_id) {
                Ok(Some(record)) if record.path.is_dir() => return Ok(record.path),
                Ok(Some(record)) => {
                    log::warn!(
                        "session {session_id} is bound to worktree {} but it is missing; \
                         falling back to workspace root {}",
                        record.path.display(),
                        path.display()
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    log::warn!(
                        "session {session_id} worktree binding lookup failed: {error}; \
                         falling back to workspace root {}",
                        path.display()
                    );
                }
            }
            Ok(path)
        }
        None => {
            let path = qaqh_config::platform::default_session_workspace_dir(session_id);
            std::fs::create_dir_all(&path).map_err(|error| {
                format!(
                    "create default session workspace {}: {error}",
                    path.display()
                )
            })?;
            Ok(path)
        }
    }
}

impl AgentRegistry {

    pub fn register_root_agent(
        &mut self,
        session_id: &str,
        created_at_ms: i64,
    ) -> QaqhResult<AgentMetadata> {
        self.owners
            .ensure_session(session_id, None, false)
            .map_err(QaqhError::message)?;
        self.agent_catalog
            .register_root_with_alias(
                session_id.to_string(),
                Some(session_id),
                created_at_ms,
            )
            .map_err(|error| error.into())
    }

    pub fn get_or_spawn(&mut self, session_id: &str) -> QaqhResult<()> {
        let owned = session_id.to_string();
        if !self
            .owners
            .db()
            .read_blocking(move |conn| qaqh_session::db::sessions::session_exists(conn, &owned))
            .map_err(QaqhError::message)?
        {
            return Err(QaqhError::not_found(format!(
                "session {session_id} not found"
            )));
        }
        self.ensure_agent_projection(session_id)?;
        if self.instances.contains_key(session_id) {
            return Ok(());
        }
        self.spawn_session_inprocess(session_id)?;
        Ok(())
    }

    pub fn spawn_new(&mut self, session_id: &str) -> QaqhResult<()> {
        if self.instances.contains_key(session_id) {
            return Err(format!("agent already running for {session_id}").into());
        }
        self.spawn_session_inprocess(session_id)
    }

    pub(crate) fn spawn_subagent_v2(
        &mut self,
        session_id: &str,
        parent_session_id: &str,
        requested_name: &str,
        options: SubagentSpawnOptions<'_>,
    ) -> QaqhResult<SpawnedSubagentInfo> {
        if parent_session_id.is_empty() {
            return Err("subagent v2 requires a parent_session_id".into());
        }
        self.ensure_agent_projection(parent_session_id)?;
        let parent = self
            .agent_catalog
            .get_by_id(parent_session_id)
            .cloned()
            .ok_or_else(|| format!("subagent parent metadata missing for {parent_session_id}"))?;
        if parent.agent_path.depth() >= self.max_depth {
            return Err(format!(
                "subagent max depth {} reached at parent {} (depth {}); nesting depth is a kernel constant (ADR-0018)",
                self.max_depth,
                parent.agent_path,
                parent.agent_path.depth()
            ).into());
        }
        let child_path = parent
            .agent_path
            .child(requested_name)
            .map_err(|error| format!("invalid subagent name {requested_name:?}: {error}"))?;
        if self
            .agent_catalog
            .get_by_path(parent.root_session_id.as_str(), &child_path)
            .is_some()
        {
            return Err(format!(
                "subagent path {child_path} already exists in root {}",
                parent.root_session_id
            )
            .into());
        }

        let requested = options
            .workspace
            .map(str::trim)
            .filter(|workspace| !workspace.is_empty() && *workspace != ".");
        let cwd = match requested {
            Some(workspace) => {
                let path = std::path::PathBuf::from(workspace);
                let path = std::fs::canonicalize(&path)
                    .map(crate::service::normalize_workspace_path)
                    .map_err(|error| {
                        format!(
                            "subagent workspace does not exist: {} ({error})",
                            path.display()
                        )
                    })?;
                if !path.is_dir() {
                    return Err(format!(
                        "subagent workspace is not a directory: {}",
                        path.display()
                    )
                    .into());
                }
                path.to_string_lossy().into_owned()
            }
            None => session_cwd(&self.owners, session_id)
                .or_else(|| session_cwd(&self.owners, parent_session_id))
                .unwrap_or_else(|| {

                    qaqh_config::platform::default_session_workspace_dir(session_id)
                        .to_string_lossy()
                        .into_owned()
                }),
        };
        let parent_id = parent_session_id.to_string();
        let parent_row_selection = self
            .owners
            .db()
            .read_blocking(move |conn| qaqh_session::db::sessions::session_row(conn, &parent_id))
            .map_err(QaqhError::message)?
            .ok_or_else(|| QaqhError::not_found("subagent parent session not found"))?
            .model_selection;

        let child_selection = options
            .selection
            .cloned()
            .map(crate::session_meta::model_selection_to_vocab)
            .or(parent_row_selection)
            .map(qaqh_protocol::SettingOverride::Use);

        self.owners
            .ensure_session(session_id, Some(parent_session_id), options.ephemeral)
            .map_err(|error| {
                format!("ensure child business session row for {session_id}: {error}")
            })?;

        let (tool_mode, custom_tools) = if options.tools.is_empty() {
            (qaqh_tool_core::tool_mode::STANDARD.to_string(), Vec::new())
        } else {
            (
                qaqh_tool_core::tool_mode::CUSTOM.to_string(),
                options.tools.to_vec(),
            )
        };
        self.owners
            .db()
            .write_blocking({
                let owned = session_id.to_string();
                move |conn| {
                    qaqh_session::db::sessions::update_session_columns(
                        conn,
                        &owned,
                        &qaqh_session::db::sessions::SessionColumnPatch {
                            title: None,
                            title_source: None,
                            cwd: Some(cwd),
                            model: None,
                            tool_mode: Some(tool_mode),
                            model_selection: child_selection,
                            custom_tools: Some(custom_tools),
                            frozen_annotation: None,
                            archived: None,
                            ephemeral: None,
                            expected_settings_revision: None,
                            increment_settings_revision: false,
                        },
                    )
                }
            })
            .map_err(|error| format!("persist child cwd for {session_id}: {error}"))?;

        if options.fork {
            let parent = parent_session_id.to_string();
            let child = session_id.to_string();
            let seeded = self
                .owners
                .db()
                .write_blocking(move |conn| {
                    qaqh_session::db::fork::fork_session_prefix(conn, &parent, &child)
                })
                .map_err(|error| format!("fork seed for {session_id}: {error}"))?;
            log::info!("[subagent] fork seeded {seeded} completed turn(s) into {session_id}");
        }

        let identity = Some((parent.clone(), child_path.clone()));
        self.spawn_subagent_internal(
            session_id,
            parent_session_id,
            identity,
            session_id.to_string(),
            options.ephemeral,
        )?;
        Ok(SpawnedSubagentInfo {
            child_session_id: session_id.to_string(),
            parent_agent_path: parent.agent_path,
            child_agent_path: child_path,
        })
    }

    pub(super) fn spawn_subagent_internal(
        &mut self,
        session_id: &str,
        parent_session: &str,
        identity: Option<(AgentMetadata, AgentPath)>,
        child_session_id: String,
        ephemeral: bool,
    ) -> QaqhResult<()> {
        if self.instances.contains_key(session_id) {
            return Err(format!("agent already running for {session_id}").into());
        }
        if !ephemeral {
            self.owners
                .set_ephemeral(session_id, false)
                .map_err(|error| {
                    format!("persist subagent persistence for {session_id}: {error}")
                })?;
        }
        let root_session = if parent_session.is_empty() {
            session_id.to_string()
        } else {
            self.supervisor.root_of(parent_session)
        };

        let reservation = self.reserve_spawn(&root_session, session_id)?;

        if let Err(error) = self.spawn_session_inprocess(session_id) {
            let _ = self.release_spawn(
                &root_session,
                &reservation.reservation_id,
                ReleaseReason::Cancelled,
            );
            return Err(error);
        }
        if !parent_session.is_empty()
            && parent_session != session_id
            && let Err(error) = self.link_subagent(parent_session, session_id)
        {
            self.close(session_id);
            let _ = self.release_spawn(
                &root_session,
                &reservation.reservation_id,
                ReleaseReason::Cancelled,
            );
            return Err(error);
        }
        if let Some((parent, child_path)) = identity {
            let metadata = AgentMetadata {
                root_session_id: parent.root_session_id.clone(),
                agent_id: child_session_id.clone(),
                agent_path: child_path,
                parent_agent_path: Some(parent.agent_path),
                nickname: None,
                role: None,
                created_at_ms: unix_ms(),
            };
            if let Err(error) = self
                .agent_catalog
                .register_with_alias(metadata, Some(session_id))
            {
                self.close(session_id);
                let _ = self.release_spawn(
                    &root_session,
                    &reservation.reservation_id,
                    ReleaseReason::Reconciliation,
                );
                return Err(error.into());
            }
        }
        if let Err(error) = self.commit_spawn(&root_session, &reservation.reservation_id) {
            self.agent_catalog.remove(child_session_id.as_str());
            self.close(session_id);
            let _ = self.release_spawn(
                &root_session,
                &reservation.reservation_id,
                ReleaseReason::Reconciliation,
            );
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn spawn_session_inprocess(&mut self, session_id: &str) -> QaqhResult<()> {
        if self.instances.contains_key(session_id) {
            return Err(format!("agent already running for {session_id}").into());
        }

        let agent_config = crate::agent::session_config::session_effective_config(
            &self.owners,
            session_id,
        )
        .map_err(QaqhError::message)?;

        let ws_dir = ensure_session_workspace(&self.owners, session_id)?;
        let session = crate::session_meta::read(&self.owners, session_id)
            .ok_or_else(|| format!("session metadata unavailable for {session_id}"))?;
        let owner = self.owners.get_or_create(session_id);

        let hosts = self
            .tool_hosts
            .as_ref()
            .cloned()
            .ok_or_else(|| QaqhError::message(
                "agent registry has no session tool hosts (spawn is only available through QaqhService)"
                    .to_string(),
            ))?;
        let mut input = crate::session_agent::assembly::SpawnInput::for_session(
            session_id,
            &agent_config,
            &session.tool_mode,
            &session.custom_tools,
            ws_dir,
            owner,
            self.exec_sessions(),
            Arc::clone(&hosts.todo),
        )?;

        let is_child = self
            .owners
            .session_parent(session_id)
            .map_err(QaqhError::message)?
            .is_some();

        let root_session_id = if is_child {
            self.owners
                .session_parent(session_id)
                .map_err(QaqhError::message)?
                .unwrap_or_else(|| session_id.to_string())
        } else {
            session_id.to_string()
        };
        let team_mode = self
            .owners
            .db()
            .read_blocking({
                let root = root_session_id.clone();
                move |conn| {
                    Ok::<_, qaqh_session::db::DbError>(qaqh_session::db::sessions::session_team_mode(
                        &conn, &root,
                    ))
                }
            })
            .unwrap_or(false);
        if is_child {
            input.sandbox = crate::session_agent::assembly::subagent_sandbox();
        }

        input.trusted_store = Some(Arc::clone(&self.trusted_folders));

        let mut extra_v2_tools = hosts.v2_tools(is_child, team_mode);
        extra_v2_tools.extend(crate::host_tools::build_host_tools());
        input.extra_v2_tools = extra_v2_tools;
        let loop_ = crate::session_agent::assembly::assemble(input)?;

        if let Some(router) = &self.terminal_router {
            loop_.set_terminal_port(router.clone());
        }

        if let Some(directory) = self.directory.get()
            && let Some(handle) = directory.tree_handle(&self.root)
        {
            let session_id = session_id.to_string();
            loop_.set_activity_out(Some(std::sync::Arc::new(
                move |state: qaqh_protocol::ActivityState,
                      turn_id: Option<&qaqh_protocol::TurnId>| {
                    handle.note_activity(&session_id, state, turn_id);
                },
            )));
        }

        loop_.set_workspace_resolver(workspace_resolver(std::sync::Arc::clone(&self.owners)));

        self.instances.insert(
            session_id.to_string(),
            AgentInstance {
                session_id: session_id.to_string(),
                loop_,
            },
        );
        self.set_agent_residency(session_id, ListedAgentResidency::Loaded);
        log::info!("[session] spawned session loop for session={session_id}");
        Ok(())
    }

    pub(super) fn ensure_loaded_for_command(&mut self, session_id: &str) -> QaqhResult<()> {
        self.get_or_spawn(session_id)
    }

    pub(super) fn link_subagent(&mut self, parent: &str, child: &str) -> QaqhResult<()> {
        self.supervisor.link(parent, child).map_err(QaqhError::from)
    }

    pub(super) fn children_of(&self, parent: &str) -> Vec<String> {
        self.supervisor.children_of(parent)
    }

    #[doc(hidden)]
    pub fn subagent_children(&self, parent: &str) -> Vec<String> {
        self.children_of(parent)
    }
}

#[cfg(test)]
mod tests {
    use crate::tool_hosts::SessionToolHosts;
    use std::sync::Arc;

    struct StubSubagent;
    impl qaqh_subagent::SubagentHost for StubSubagent {
        fn spawn_subagent<'a>(
            &'a self,
            _r: qaqh_subagent::SpawnSubagentRequest<'a>,
        ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::SpawnedSubagent, String>> {
            Box::pin(async { Err("stub".into()) })
        }
        fn list_agents<'a>(
            &'a self,
            _c: &'a str,
            _p: &'a str,
        ) -> qaqh_subagent::HostFuture<'a, Result<Vec<qaqh_subagent::ListedAgent>, String>> {
            Box::pin(async { Err("stub".into()) })
        }
        fn send_agent_message<'a>(
            &'a self,
            _r: qaqh_subagent::SendAgentMessageRequest<'a>,
        ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::SentAgentMessage, String>> {
            Box::pin(async { Err("stub".into()) })
        }
        fn wait_agent<'a>(
            &'a self,
            _r: qaqh_subagent::WaitAgentRequest<'a>,
        ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::WaitAgentOutcome, String>> {
            Box::pin(async { Err("stub".into()) })
        }
        fn interrupt_agent<'a>(
            &'a self,
            _r: qaqh_subagent::InterruptAgentRequest<'a>,
        ) -> qaqh_subagent::HostFuture<'a, Result<qaqh_subagent::InterruptedAgent, String>> {
            Box::pin(async { Err("stub".into()) })
        }
    }

    struct StubTask;
    impl qaqh_subagent::TaskBoardHost for StubTask {
        fn task_create(
            &self,
            _r: qaqh_subagent::TaskCreateRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".into())
        }
        fn task_claim(
            &self,
            _r: qaqh_subagent::TaskClaimRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".into())
        }
        fn task_update(
            &self,
            _r: qaqh_subagent::TaskUpdateRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".into())
        }
        fn task_close(
            &self,
            _r: qaqh_subagent::TaskCloseRequest<'_>,
        ) -> Result<qaqh_subagent::TaskBoardTask, String> {
            Err("stub".into())
        }
        fn task_list(
            &self,
            _r: qaqh_subagent::TaskListRequest<'_>,
        ) -> Result<qaqh_subagent::TaskListPage, String> {
            Err("stub".into())
        }
    }

    struct StubGitx;
    impl qaqh_gitx::GitxHost for StubGitx {
        fn source_workspace(&self, _session_id: &str) -> Option<std::path::PathBuf> {
            None
        }
    }

    struct StubGoal;
    impl qaqh_subagent::goal::GoalHost for StubGoal {
        fn create_goal(
            &self,
            _s: &str,
            _o: &str,
            _b: Option<u64>,
        ) -> Result<qaqh_subagent::goal::GoalView, String> {
            Err("stub".into())
        }
        fn update_goal_status(
            &self,
            _s: &str,
            _st: qaqh_protocol::GoalStatus,
        ) -> Result<qaqh_subagent::goal::GoalView, String> {
            Err("stub".into())
        }
        fn get_goal(
            &self,
            _s: &str,
        ) -> Result<Option<qaqh_subagent::goal::GoalView>, String> {
            Ok(None)
        }
    }

    fn stub_hosts() -> SessionToolHosts {
        SessionToolHosts {
            subagent: Arc::new(StubSubagent),
            task: Arc::new(StubTask),
            goal: Arc::new(StubGoal),
            gitx: Arc::new(StubGitx),
            todo: Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
        }
    }

    fn manager_for(is_child: bool, team_mode: bool) -> qaqh_tools::workspace::ToolManager {
        let hosts = stub_hosts();

        let tools = hosts.v2_tools(is_child, team_mode);
        let registry = qaqh_tool_core::v2::NativeToolRegistry::build(tools)
            .expect("v2 registry names are unique across tool groups");
        let mut mgr = qaqh_tools::workspace::ToolManager::new();
        mgr.install_native_registry(registry);
        mgr
    }

    #[test]
    fn team_mode_switches_the_collaboration_surface() {
        let agent = manager_for(true, false);
        for name in [
            "spawn_subagent",
            "send_message",
            "wait_agent",
            "list_agents",
            "interrupt_agent",
        ] {
            assert!(agent.lookup(name).is_some(), "{name} must be callable");
        }
        for name in ["task_create", "task_list", "board_post", "board_list"] {
            assert!(
                agent.lookup(name).is_none(),
                "{name} must be absent without team mode"
            );
        }
        for name in [
            "worktree_list",
            "worktree_create",
            "worktree_bind",
            "worktree_unbind",
            "worktree_remove",
        ] {
            assert!(agent.lookup(name).is_some(), "{name} must be callable");
        }

        let team = manager_for(true, true);
        for name in [
            "task_create",
            "task_claim",
            "task_update",
            "task_close",
            "task_list",
            "worktree_list",
            "worktree_create",
            "worktree_bind",
            "worktree_unbind",
            "worktree_remove",
        ] {
            assert!(team.lookup(name).is_some(), "{name} must be callable");
            assert!(
                team.lookup("board_post").is_none() && team.lookup("board_list").is_none(),
                "board_* must stay retired (ADR-0033)"
            );
        }

        let root_team = manager_for(false, true);
        assert!(root_team.lookup("create_goal").is_some(), "goal 仍只挂根");
        let root = manager_for(false, false);
        assert!(root.lookup("create_goal").is_some());
        assert!(root.lookup("task_create").is_none());
        assert!(root.lookup("spawn_subagent").is_some());
    }
}
