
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
            let path = qaqh_config_schema::platform::default_session_workspace_dir(session_id);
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

    pub(crate) fn ensure_team_membership(
        &mut self,
        session_id: &str,
    ) -> QaqhResult<crate::team::MemberIdentity> {
        self.ensure_team_for_session(session_id)?;
        self.teams
            .by_head_session(session_id)
            .cloned()
            .ok_or_else(|| QaqhError::message(format!("team membership missing for {session_id}")))
    }

    fn ensure_team_for_session(&mut self, session_id: &str) -> QaqhResult<()> {
        if self.teams.by_head_session(session_id).is_some() {
            return Ok(());
        }
        if let Some(row) = self
            .owners
            .db()
            .read_blocking({
                let owned = session_id.to_string();
                move |conn| qaqh_session::db::team::member_by_head_session(conn, &owned)
            })
            .map_err(QaqhError::message)?
        {
            let team_id = row.team_id.clone();
            self.cold_load_team(&team_id)?;
            return Ok(());
        }
        let team_id = format!("team-{session_id}");
        let lead = MemberIdentity {
            team_id: team_id.clone(),
            member_id: session_id.to_string(),
            name: "lead".to_string(),
            role: qaqh_session::db::team::MEMBER_ROLE_LEAD.to_string(),
            interaction_policy: qaqh_protocol::InteractionPolicy::Interactive,
            head_session_id: session_id.to_string(),
            reply_to_member_id: None,
            created_at_ms: unix_ms(),
        };
        let owned = lead.clone();
        self.owners
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::team::team_insert(
                    conn,
                    &qaqh_session::db::team::NewTeam {
                        team_id: &owned.team_id,
                        lead_member_id: Some(owned.member_id.as_str()),
                        created_at_ms: owned.created_at_ms,
                    },
                )?;
                qaqh_session::db::team::member_insert(
                    conn,
                    &qaqh_session::db::team::NewTeamMember {
                        member_id: &owned.member_id,
                        team_id: &owned.team_id,
                        name: &owned.name,
                        role: &owned.role,
                        interaction_policy: crate::team::router::policy_to_str(
                            owned.interaction_policy,
                        ),
                        head_session_id: &owned.head_session_id,
                        reply_to_member_id: owned.reply_to_member_id.as_deref(),
                        created_at_ms: owned.created_at_ms,
                    },
                )
            })
            .map_err(|error| QaqhError::message(format!("create team for {session_id}: {error}")))?;
        self.teams.register(lead);
        Ok(())
    }

    pub(crate) fn cold_load_team(&mut self, team_id: &str) -> QaqhResult<()> {
        let rows = self
            .owners
            .db()
            .read_blocking({
                let owned = team_id.to_string();
                move |conn| qaqh_session::db::team::member_list(conn, &owned)
            })
            .map_err(QaqhError::message)?;
        for row in rows {
            self.teams.register(MemberIdentity::from(row));
        }
        Ok(())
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
        self.ensure_member_projection(session_id)?;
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

    pub(crate) fn spawn_teammate(
        &mut self,
        session_id: &str,
        caller_session_id: &str,
        requested_name: &str,
        options: SubagentSpawnOptions<'_>,
    ) -> QaqhResult<SpawnedSubagentInfo> {
        if caller_session_id.is_empty() {
            return Err("teammate spawn requires a caller session".into());
        }
        validate_member_name(requested_name)?;
        self.ensure_team_for_session(caller_session_id)?;
        let caller = self
            .teams
            .by_head_session(caller_session_id)
            .cloned()
            .expect("ensure_team guarantees caller member");
        let team_id = caller.team_id.clone();
        if self.teams.by_name(&team_id, requested_name).is_some() {
            return Err(format!(
                "teammate name {requested_name:?} already exists in team {team_id}"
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
                .or_else(|| session_cwd(&self.owners, caller_session_id))
                .unwrap_or_else(|| {

                    qaqh_config_schema::platform::default_session_workspace_dir(session_id)
                        .to_string_lossy()
                        .into_owned()
                }),
        };
        let parent_id = caller_session_id.to_string();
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
            .ensure_session(session_id, Some(caller_session_id), options.ephemeral)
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
            let source = caller_session_id.to_string();
            let child = session_id.to_string();
            let seeded = self
                .owners
                .db()
                .write_blocking(move |conn| {
                    qaqh_session::db::fork::fork_session_prefix(conn, &source, &child)
                })
                .map_err(|error| format!("fork seed for {session_id}: {error}"))?;
            log::info!("[subagent] fork seeded {seeded} completed turn(s) into {session_id}");
        }

        let member = MemberIdentity {
            team_id: team_id.clone(),
            member_id: session_id.to_string(),
            name: requested_name.to_string(),
            role: qaqh_session::db::team::MEMBER_ROLE_TEAMMATE.to_string(),
            interaction_policy: options.interaction_policy,
            head_session_id: session_id.to_string(),
            reply_to_member_id: Some(caller.member_id),
            created_at_ms: unix_ms(),
        };
        let lead_head = self
            .teams
            .lead_of_team(&team_id)
            .map(|lead| lead.head_session_id.clone())
            .unwrap_or_else(|| caller_session_id.to_string());
        self.spawn_subagent_internal(session_id, &lead_head, Some(member), options.ephemeral)?;
        Ok(SpawnedSubagentInfo {
            child_session_id: session_id.to_string(),
            team_id,
            member_id: session_id.to_string(),
            name: requested_name.to_string(),
        })
    }

    pub(super) fn spawn_subagent_internal(
        &mut self,
        session_id: &str,
        root_session: &str,
        member: Option<MemberIdentity>,
        ephemeral: bool,
    ) -> QaqhResult<()> {
        if self.instances.contains_key(session_id) {
            return Err(format!("agent already running for {session_id}").into());
        }
        if !ephemeral {
            self.owners
                .set_ephemeral(session_id, false)
                .map_err(|error| {
                    format!("persist teammate persistence for {session_id}: {error}")
                })?;
        }
        let reservation = self.reserve_spawn(root_session, session_id)?;
        if let Some(identity) = member.as_ref() {
            if let Err(error) = self.persist_member(identity) {
                let _ = self.release_spawn(
                    root_session,
                    &reservation.reservation_id,
                    ReleaseReason::Cancelled,
                );
                return Err(error);
            }
        }
        let spawn_result = self.spawn_session_inprocess(session_id);
        if let Err(error) = spawn_result {
            if let Some(identity) = member.as_ref() {
                let closure_id = identity.member_id.clone();
                let team_id = identity.team_id.clone();
                let _ = self.owners.db().write_blocking(move |conn| {
                    qaqh_session::db::team::member_delete(conn, &team_id, &closure_id)
                });
                self.teams.remove_member(&identity.member_id);
            }
            let _ = self.release_spawn(
                root_session,
                &reservation.reservation_id,
                ReleaseReason::Cancelled,
            );
            return Err(error);
        }
        if let Err(error) = self.commit_spawn(root_session, &reservation.reservation_id) {
            if let Some(identity) = member {
                let member_id = identity.member_id;
                let closure_id = member_id.clone();
                let _ = self.owners.db().write_blocking(move |conn| {
                    qaqh_session::db::team::member_delete(
                        conn,
                        &identity.team_id,
                        &closure_id,
                    )
                });
                self.teams.remove_member(&member_id);
            }
            self.close(session_id);
            let _ = self.release_spawn(
                root_session,
                &reservation.reservation_id,
                ReleaseReason::Reconciliation,
            );
            return Err(error);
        }
        Ok(())
    }

    fn persist_member(&self, identity: &MemberIdentity) -> QaqhResult<()> {
        let owned = identity.clone();
        self.owners
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::team::member_insert(
                    conn,
                    &qaqh_session::db::team::NewTeamMember {
                        member_id: &owned.member_id,
                        team_id: &owned.team_id,
                        name: &owned.name,
                        role: &owned.role,
                        interaction_policy: crate::team::router::policy_to_str(
                            owned.interaction_policy,
                        ),
                        head_session_id: &owned.head_session_id,
                        reply_to_member_id: owned.reply_to_member_id.as_deref(),
                        created_at_ms: owned.created_at_ms,
                    },
                )
            })
            .map_err(|error| {
                QaqhError::message(format!(
                    "persist team member {}: {error}",
                    identity.member_id
                ))
            })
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

        self.ensure_member_projection(session_id)?;
        let member = self.teams.by_head_session(session_id).cloned();
        let is_child = member.as_ref().is_some_and(|m| !m.is_lead());
        let team_mode = self
            .owners
            .db()
            .read_blocking({
                let session = session_id.to_string();
                move |conn| {
                    let mut cursor = session;
                    while let Some(parent) =
                        qaqh_session::db::sessions::session_parent(conn, &cursor)?
                    {
                        cursor = parent;
                    }
                    Ok::<_, qaqh_session::db::DbError>(qaqh_session::db::sessions::session_team_mode(
                        conn, &cursor,
                    ))
                }
            })
            .unwrap_or(false);
        input.sandbox = crate::session_agent::assembly::sandbox_for_policy(
            member.as_ref().map(|m| m.interaction_policy),
        );

        input.trusted_store = Some(Arc::clone(&self.trusted_folders));

        let interaction_host = Arc::new(
            crate::tool_interaction_host::SessionToolInteractionHost::new(Arc::clone(&input.owner)),
        );
        let mut extra_v2_tools = hosts.v2_tools(is_child, team_mode);
        extra_v2_tools.extend(crate::host_tools::build_host_tools(Some(
            Arc::clone(&interaction_host) as Arc<dyn qaqh_tool_core::ToolInteractionHost>,
        )));
        input.extra_v2_tools = extra_v2_tools;
        let loop_ = crate::session_agent::assembly::assemble(input)?;
        loop_.set_tool_interaction_host(interaction_host);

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
            "spawn_teammate",
            "send_message",
            "wait_teammate",
            "list_teammates",
            "interrupt_teammate",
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
        assert!(root.lookup("spawn_teammate").is_some());
    }
}

fn validate_member_name(name: &str) -> QaqhResult<()> {
    if name.is_empty()
        || name.len() > 64
        || matches!(name, "lead" | "root" | "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(format!(
            "invalid teammate name {name:?}; use lowercase [a-z0-9_] (max 64); 'lead' is reserved"
        )
        .into());
    }
    Ok(())
}
