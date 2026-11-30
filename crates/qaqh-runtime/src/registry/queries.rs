
use super::*;

use crate::error::{QaqhError, QaqhResult};

fn non_empty_answer(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl AgentRegistry {

    pub fn memory_components(&self) -> Vec<qaqh_memwatch::ComponentMemory> {
        let mut worker_heap = self
            .instances
            .capacity()
            .saturating_mul(std::mem::size_of::<(String, AgentInstance)>());
        let mut session_id_bytes = 0usize;
        let mut session_workers = 0_u64;
        let mut subagent_workers = 0_u64;
        for (session_id, _instance) in &self.instances {
            session_id_bytes = session_id_bytes.saturating_add(session_id.capacity());
            worker_heap = worker_heap.saturating_add(std::mem::size_of::<AgentInstance>());

            if self.supervisor.parent_of(session_id).is_some() {
                subagent_workers += 1;
            } else {
                session_workers += 1;
            }
        }

        vec![
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.workers".into(),
                item_count: self.instances.len() as u64,
                payload_bytes: Some(session_id_bytes as u64),
                heap_estimate_bytes: Some(worker_heap as u64),
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.lifecycle_maps".into(),
                item_count: self
                    .residency
                    .len()
                    .saturating_add(self.quota_ledgers.len())
                    .saturating_add(self.outbound_attempts.len())
                    .saturating_add(self.outbound_attempts.len())
                    as u64,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.session_workers".into(),
                item_count: session_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.subagent_workers".into(),
                item_count: subagent_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
        ]
    }

    pub fn agent_metadata(&self, agent_id: &str) -> Option<AgentMetadata> {
        self.agent_catalog.get_by_id(agent_id).cloned()
    }

    pub fn loop_for(
        &self,
        session_id: &str,
    ) -> Option<Arc<qaqh_agent_runtime::session_loop::SessionLoop>> {
        self.instances.get(session_id).map(|instance| {
            let loop_ = &instance.loop_;
            Arc::clone(loop_)
        })
    }

    pub fn list_agents_for_caller(
        &mut self,
        caller_session_id: &str,
        path_prefix: &str,
    ) -> QaqhResult<Vec<AgentMetadata>> {
        self.ensure_agent_projection(caller_session_id)?;
        let caller = self
            .agent_catalog
            .get_by_id(caller_session_id)
            .cloned()
            .ok_or_else(|| format!("caller agent metadata missing for {caller_session_id}"))?;
        let prefix = caller
            .agent_path
            .resolve(path_prefix)
            .map_err(|error| format!("invalid path prefix {path_prefix:?}: {error}"))?;
        if prefix.is_morpheus() != caller.agent_path.is_morpheus() {
            return Err(format!(
                "path prefix {prefix} crosses agent namespaces from {}",
                caller.agent_path
            )
            .into());
        }
        Ok(self
            .agent_catalog
            .list_prefix(caller.root_session_id.as_str(), &prefix))
    }

    pub fn list_agents_with_state_for_caller(
        &mut self,
        caller_session_id: &str,
        path_prefix: &str,
    ) -> QaqhResult<Vec<ListedAgent>> {
        let agents = self.list_agents_for_caller(caller_session_id, path_prefix)?;
        let mut listed = Vec::with_capacity(agents.len());
        for agent in agents {
            let residency = self.agent_residency(agent.agent_id.as_str());
            let (status, outcome) = self.listed_agent_status(&agent, residency)?;
            listed.push(ListedAgent {
                root_session_id: agent.root_session_id.as_str().to_string(),
                agent_id: agent.agent_id.as_str().to_string(),
                agent_path: agent.agent_path.as_str().to_string(),
                parent_agent_path: agent
                    .parent_agent_path
                    .as_ref()
                    .map(|path| path.as_str().to_string()),
                nickname: agent.nickname.clone(),
                role: agent.role.clone(),
                status,
                residency,
                created_at_ms: agent.created_at_ms,

                outcome,
            });
        }
        Ok(listed)
    }

    pub(super) fn agent_residency(&self, agent_id: &str) -> ListedAgentResidency {
        self.residency
            .get(agent_id)
            .copied()
            .unwrap_or(ListedAgentResidency::Unloaded)
    }

    pub(super) fn set_agent_residency(&mut self, agent_id: &str, residency: ListedAgentResidency) {
        self.residency.insert(agent_id.to_string(), residency);
    }

    pub(super) fn listed_agent_status(
        &self,
        agent: &AgentMetadata,
        residency: ListedAgentResidency,
    ) -> QaqhResult<(ListedAgentStatus, Option<qaqh_subagent::AgentOutcome>)> {
        if residency == ListedAgentResidency::Loaded
            && let Some(instance) = self.instances.get(agent.agent_id.as_str())
        {
            let loop_ = &instance.loop_;
            if loop_.waiting_user() {
                return Ok((ListedAgentStatus::WaitingUser, None));
            }
            if loop_.turn_inflight() {
                return Ok((ListedAgentStatus::Running, None));
            }

        }

        match self.owners.session_run_state(agent.agent_id.as_str()) {
            Ok(qaqh_session::owner::SessionRunState::Running) => {
                Ok((ListedAgentStatus::Running, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Waiting) => {
                Ok((ListedAgentStatus::WaitingUser, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Cancelling) => {
                Ok((ListedAgentStatus::Running, None))
            }
            Ok(qaqh_session::owner::SessionRunState::NeverStarted) => {
                Ok((ListedAgentStatus::PendingInit, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Idle) => {
                self.last_terminal_projection(agent.agent_id.as_str())
            }
            Err(error) => Err(format!("business status for {}: {error}", agent.agent_id).into()),
        }
    }

    fn last_terminal_projection(
        &self,
        session_id: &str,
    ) -> QaqhResult<(ListedAgentStatus, Option<qaqh_subagent::AgentOutcome>)> {
        let session = session_id.to_string();
        let row = self
            .owners
            .db()
            .read_blocking(move |conn| {
                let Some((turn_id, terminal)) =
                    qaqh_session::db::turns::last_turn_terminal(conn, &session)?
                else {
                    return Ok(None);
                };
                let answer = qaqh_session::db::view::turn_answer_text(conn, &session, &turn_id)?;
                Ok::<_, qaqh_session::db::DbError>(Some((terminal, answer)))
            })
            .map_err(|error| format!("terminal projection for {session_id}: {error}"))?;
        Ok(match row {
            None => (ListedAgentStatus::PendingInit, None),
            Some((qaqh_core_vocab::TurnTerminal::Completed, answer)) => (
                ListedAgentStatus::Completed,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer),
                    exit_code: 0,
                }),
            ),
            Some((qaqh_core_vocab::TurnTerminal::Failed { message, .. }, answer)) => (
                ListedAgentStatus::Errored,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer).or(Some(message)),
                    exit_code: 1,
                }),
            ),
            Some(
                (
                    qaqh_core_vocab::TurnTerminal::Cancelled { .. }
                    | qaqh_core_vocab::TurnTerminal::Interrupted { .. },
                    _,
                ),
            ) => (ListedAgentStatus::Interrupted, None),
        })
    }

    pub fn session_inflight(&self, session_id: &str) -> bool {
        self.instances
            .get(session_id)
            .is_some_and(|instance| instance.loop_.turn_inflight())
    }

    pub fn resolve_agent_for_caller(
        &mut self,
        caller_session_id: &str,
        target: &str,
    ) -> QaqhResult<AgentMetadata> {
        self.ensure_agent_projection(caller_session_id)?;

        if target.contains('-') {
            if let Some(metadata) = self.agent_catalog.get_by_id(target).cloned() {
                return Ok(metadata);
            }
            let exists = self
                .owners
                .db()
                .read_blocking({
                    let target = target.to_string();
                    move |conn| qaqh_session::db::sessions::session_exists(conn, &target)
                })
                .map_err(QaqhError::message)?;
            if exists {
                self.ensure_agent_projection(target)?;
                return self
                    .agent_catalog
                    .get_by_id(target)
                    .cloned()
                    .ok_or_else(|| format!("target projection missing for {target}").into());
            }
        }
        let caller = self
            .agent_catalog
            .get_by_id(caller_session_id)
            .cloned()
            .ok_or_else(|| format!("caller agent metadata missing for {caller_session_id}"))?;
        let target_path = caller
            .agent_path
            .resolve(target)
            .map_err(|error| format!("invalid target agent path {target:?}: {error}"))?;
        if target_path.is_morpheus() != caller.agent_path.is_morpheus() {
            return Err(format!(
                "target {target_path} crosses agent namespaces from {}",
                caller.agent_path
            )
            .into());
        }
        self.agent_catalog
            .get_by_path(caller.root_session_id.as_str(), &target_path)
            .cloned()
            .ok_or_else(|| format!("target agent not found: {target_path}").into())
    }

    pub(super) fn ensure_agent_projection(&mut self, session_id: &str) -> QaqhResult<()> {
        if session_id.is_empty() || self.agent_catalog.get_by_id(session_id).is_some() {
            return Ok(());
        }
        let parent = self
            .owners
            .session_parent(session_id)
            .map_err(|error| format!("business parent lookup for {session_id}: {error}"))?;
        let Some(parent) = parent else {
            self.register_root_agent(session_id, unix_ms())?;
            return Ok(());
        };
        self.ensure_agent_projection(&parent)?;
        let parent_meta = self
            .agent_catalog
            .get_by_id(&parent)
            .cloned()
            .ok_or_else(|| format!("parent projection missing for {parent}"))?;
        if self.spawn_names.is_none() {
            self.spawn_names = Some(
                self.owners
                    .db()
                    .read_blocking(|conn| qaqh_session::db::view::spawn_names(conn))
                    .map_err(QaqhError::message)?,
            );
        }
        let name = self
            .spawn_names
            .as_ref()
            .and_then(|names| names.get(session_id).cloned())
            .unwrap_or_else(|| {

                format!(
                    "sub_{}",
                    session_id
                        .replace('-', "")
                        .chars()
                        .take(12)
                        .collect::<String>()
                )
                .to_ascii_lowercase()
            });
        let child_path = parent_meta
            .agent_path
            .child(&name)
            .map_err(|error| format!("invalid projected child name {name:?}: {error}"))?;
        let metadata = AgentMetadata {
            root_session_id: parent_meta.root_session_id.clone(),
            agent_id: session_id.to_string(),
            agent_path: child_path,
            parent_agent_path: Some(parent_meta.agent_path.clone()),
            nickname: None,
            role: Some(name),
            created_at_ms: unix_ms(),
        };
        self.agent_catalog
            .register_with_alias(metadata, Some(session_id))
            .map_err(|error| -> QaqhError { error.into() })?;
        self.supervisor
            .link(&parent, session_id)
            .map_err(QaqhError::from)?;
        Ok(())
    }

    pub fn activities(&self) -> Vec<crate::activity::SessionActivity> {
        let now = unix_ms().max(0) as u64;
        self.instances
            .values()
            .map(|instance| self.activity_of(instance, now))
            .collect()
    }

    pub fn activity(&self, session_id: &str) -> Option<crate::activity::SessionActivity> {
        let instance = self.instances.get(session_id)?;
        Some(self.activity_of(instance, unix_ms().max(0) as u64))
    }

    fn activity_of(
        &self,
        instance: &AgentInstance,
        now: u64,
    ) -> crate::activity::SessionActivity {
        let loop_ = &instance.loop_;
        let state = if loop_.waiting_user() {
            qaqh_core_vocab::ActivityState::WaitingUser
        } else {
            match loop_.activity_state() {
                qaqh_core_vocab::ActivityState::Running => {
                    qaqh_core_vocab::ActivityState::Running
                }
                qaqh_core_vocab::ActivityState::WaitingUser => {
                    qaqh_core_vocab::ActivityState::WaitingUser
                }
                qaqh_core_vocab::ActivityState::Cancelling => {
                    qaqh_core_vocab::ActivityState::Cancelling
                }
                _ => qaqh_core_vocab::ActivityState::Idle,
            }
        };
        crate::activity::SessionActivity {
            session_id: instance.session_id.clone(),
            state,
            turn_id: loop_.active_turn(),
            seq: 0,
            updated_at: now,
        }
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        self.instances.contains_key(session_id)
    }

    pub fn run_state_snapshot(&self) -> HashMap<String, qaqh_core_vocab::ActivityState> {
        self.activities()
            .into_iter()
            .map(|activity| (activity.session_id, activity.state))
            .collect()
    }
}
