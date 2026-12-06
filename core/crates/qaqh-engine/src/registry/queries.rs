
use super::*;

use crate::error::{QaqhError, QaqhResult};

fn non_empty_answer(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl AgentRegistry {

    pub fn memory_components(&self) -> Vec<crate::memwatch::ComponentMemory> {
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

            if self.teams.by_head_session(session_id).is_some() {
                subagent_workers += 1;
            } else {
                session_workers += 1;
            }
        }

        vec![
            crate::memwatch::ComponentMemory {
                name: "agent_registry.workers".into(),
                item_count: self.instances.len() as u64,
                payload_bytes: Some(session_id_bytes as u64),
                heap_estimate_bytes: Some(worker_heap as u64),
                ..Default::default()
            },
            crate::memwatch::ComponentMemory {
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
            crate::memwatch::ComponentMemory {
                name: "agent_registry.session_workers".into(),
                item_count: session_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
            crate::memwatch::ComponentMemory {
                name: "agent_registry.subagent_workers".into(),
                item_count: subagent_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
        ]
    }

    pub(crate) fn forget_team_at_head(&mut self, head_session_id: &str) {
        if let Some(member) = self.teams.by_head_session(head_session_id) {
            let member_id = member.member_id.clone();
            self.teams.remove_member(&member_id);
        }
    }

    pub(crate) fn member_identity(&self, session_id: &str) -> Option<crate::team::MemberIdentity> {
        self.teams.by_head_session(session_id).cloned()
    }

    pub fn loop_for(
        &self,
        session_id: &str,
    ) -> Option<Arc<crate::session_loop::SessionLoop>> {
        self.instances.get(session_id).map(|instance| {
            let loop_ = &instance.loop_;
            Arc::clone(loop_)
        })
    }

    pub(crate) fn list_agents_with_state_for_caller(
        &mut self,
        caller_session_id: &str,
    ) -> QaqhResult<Vec<ListedAgent>> {
        self.ensure_member_projection(caller_session_id)?;
        let Some(team_id) = self.teams.team_for_session(caller_session_id) else {
            return Ok(Vec::new());
        };
        let team_id = team_id.to_string();
        let members: Vec<crate::team::MemberIdentity> = self
            .teams
            .members_of_team(&team_id)
            .into_iter()
            .cloned()
            .collect();
        let mut listed = Vec::with_capacity(members.len());
        for member in members {
            let residency = self.agent_residency(member.head_session_id.as_str());
            let (status, outcome) = self.listed_agent_status(&member, residency)?;
            listed.push(ListedAgent {
                team_id: member.team_id.clone(),
                member_id: member.member_id.clone(),
                name: member.name.clone(),
                role: Some(member.role.clone()),
                interaction_policy: crate::team::router::policy_to_str(
                    member.interaction_policy,
                )
                .to_string(),
                head_session_id: member.head_session_id.clone(),
                reply_to_member_id: member.reply_to_member_id.clone(),
                status,
                residency,
                created_at_ms: member.created_at_ms,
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
        agent: &crate::team::MemberIdentity,
        residency: ListedAgentResidency,
    ) -> QaqhResult<(ListedAgentStatus, Option<qaqh_subagent::AgentOutcome>)> {
        if residency == ListedAgentResidency::Loaded
            && let Some(instance) = self.instances.get(agent.head_session_id.as_str())
        {
            let loop_ = &instance.loop_;
            if loop_.waiting_user() {
                return Ok((ListedAgentStatus::WaitingUser, None));
            }
            if loop_.turn_inflight() {
                return Ok((ListedAgentStatus::Running, None));
            }

        }

        match self.owners.session_run_state(agent.head_session_id.as_str()) {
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
                self.last_terminal_projection(agent.head_session_id.as_str())
            }
            Err(error) => Err(format!(
                "business status for {}: {error}",
                agent.head_session_id
            )
            .into()),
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
            Some((qaqh_protocol::TurnTerminal::Completed, answer)) => (
                ListedAgentStatus::Completed,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer),
                    exit_code: 0,
                }),
            ),
            Some((qaqh_protocol::TurnTerminal::Failed { message, .. }, answer)) => (
                ListedAgentStatus::Errored,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer).or(Some(message)),
                    exit_code: 1,
                }),
            ),
            Some(
                (
                    qaqh_protocol::TurnTerminal::Cancelled { .. }
                    | qaqh_protocol::TurnTerminal::Interrupted { .. },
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

    pub(crate) fn resolve_member_for_caller(
        &mut self,
        caller_session_id: &str,
        target: &str,
    ) -> QaqhResult<crate::team::MemberIdentity> {
        self.ensure_member_projection(caller_session_id)?;
        let Some(team_id) = self.teams.team_for_session(caller_session_id) else {
            return Err(format!("caller {caller_session_id} has no team").into());
        };
        let team_id = team_id.to_string();
        let target = target.trim();
        if let Some(member) = self.teams.by_name(&team_id, target) {
            return Ok(member.clone());
        }
        if let Some(member) = self.teams.member(target) {
            if member.team_id == team_id {
                return Ok(member.clone());
            }
        }
        if let Some(member) = self.teams.by_head_session(target) {
            if member.team_id == team_id {
                return Ok(member.clone());
            }
        }
        self.cold_load_team(&team_id)?;
        self.teams
            .by_name(&team_id, target)
            .or_else(|| self.teams.member(target))
            .or_else(|| self.teams.by_head_session(target))
            .cloned()
            .ok_or_else(|| {
                QaqhError::not_found(format!("no teammate {target:?} in team {team_id}"))
            })
    }

    pub(super) fn ensure_member_projection(&mut self, session_id: &str) -> QaqhResult<()> {
        if session_id.is_empty() || self.teams.by_head_session(session_id).is_some() {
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
        }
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

    pub fn run_state_snapshot(&self) -> HashMap<String, qaqh_protocol::ActivityState> {
        self.activities()
            .into_iter()
            .map(|activity| (activity.session_id, activity.state))
            .collect()
    }
}
