
use super::*;

impl AgentRegistry {
    pub(crate) fn forget_sessions(&mut self, ids: &[String]) {
        for id in ids {
            if let Some(member) = self.teams.by_head_session(id) {
                let member_id = member.member_id.clone();
                self.teams.remove_member(&member_id);
            }
            self.residency.remove(id);
            self.outbound_attempts.remove(id);
            self.quota_ledgers.remove(id);
        }
    }

    pub fn tool_catalog(
        &self,
        session_id: &str,
        mode: qaqh_protocol::ToolMode,
        capabilities: &qaqh_config::provider::ModelCapabilities,
    ) -> Result<qaqh_protocol::ToolCatalog, String> {
        self.instances
            .get(session_id)
            .map(|instance| {
                Ok(instance.loop_.tool_catalog(mode, capabilities))
            })
            .unwrap_or_else(|| Err(format!("session {session_id} is not loaded")))
    }

    pub(crate) fn loops_for_tree(
        &self,
        root: &str,
    ) -> Vec<Arc<crate::session_loop::SessionLoop>> {
        self.instances
            .get(root)
            .into_iter()
            .map(|instance| Arc::clone(&instance.loop_))
            .collect()
    }

    pub fn close(&mut self, session_id: &str) {
        self.finish_for_unload(session_id);
    }

    pub(crate) fn unload_own_tree(&mut self) {
        if self.root.is_empty() {
            return;
        }
        let root = self.root.clone();
        self.close(&root);
        self.owners.take_session(&root);
    }

    pub(super) fn finish_for_unload(&mut self, session_id: &str) {
        self.set_agent_residency(session_id, ListedAgentResidency::Unloaded);
        if let Some(instance) = self.instances.remove(session_id) {
            instance.shutdown();
        }
    }

    pub fn unload_idle_sessions(&mut self, idle_secs: u64) -> Vec<String> {
        if self.shutting_down || idle_secs == 0 {
            return Vec::new();
        }
        let unloadable: Vec<String> = self
            .instances
            .iter()
            .filter_map(|(session_id, instance)| {
                let loop_ = &instance.loop_;
                (loop_.activity_state() == qaqh_protocol::ActivityState::Idle
                    && loop_.idle_secs() >= idle_secs)
                    .then(|| session_id.clone())
            })
            .collect();
        let mut unloaded = Vec::new();
        for session_id in unloadable {
            let idle = self
                .instances
                .get(&session_id)
                .map(|instance| instance.loop_.idle_secs())
                .unwrap_or(0);
            log::info!("[registry] idle unload seed={session_id} idle={idle}s");
            self.close(&session_id);
            self.release_unwatched_owner(&session_id);
            unloaded.push(session_id);
        }
        unloaded
    }

    pub(super) fn release_unwatched_owner(&self, session_id: &str) {
        let Some(owner) = self.owners.peek(session_id) else {
            return;
        };
        if owner.subscriber_count() == 0 {
            self.owners.take_session(session_id);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    pub fn shutdown_tree(&mut self) {
        self.shutting_down = true;
        let mut session_ids: Vec<String> = self.instances.keys().cloned().collect();
        session_ids.sort();
        for session_id in session_ids {
            self.close(&session_id);
        }

        self.tool_hosts = None;
    }

    pub fn route_turn_terminal(
        &mut self,
        notice: crate::session_loop::TurnTerminalNotice,
    ) {
        use qaqh_protocol::TurnTerminal;
        use qaqh_protocol::{SubagentTerminalKind, SubagentTerminalView};

        use crate::session_input::{
            InterAgentDelivery, InterAgentEnvelope, SessionTurnInput,
        };

        use crate::actors::InternalSessionCommand;

        self.route_goal_terminal(&notice);

        let Some(trigger) = notice.trigger else {
            return;
        };
        let Some(child) = self.teams.by_head_session(&notice.session_id).cloned() else {
            return;
        };
        let Some(reply_to) = child.reply_to_member_id.clone() else {
            return;
        };
        let Some(target) = self.teams.member(&reply_to).cloned() else {
            log::warn!(
                "[team] terminal reply member {reply_to} missing (child={})",
                notice.session_id
            );
            return;
        };
        let parent = target.head_session_id.clone();

        if matches!(notice.terminal, TurnTerminal::Completed) {
            let sealed = self
                .owners
                .db()
                .read_blocking(|conn| {
                    qaqh_session::db::handoff::session_handed_off(conn, &notice.session_id)
                })
                .unwrap_or(false);
            if sealed {
                log::info!(
                    "[subagent] child {} turn {} sealed by handoff; successor owns continuation, no premature Completed push",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
        }
        let (kind, state_tag, exit) = match notice.terminal {
            TurnTerminal::Completed => (SubagentTerminalKind::Completed, "completed", 0),

            TurnTerminal::Cancelled { .. } | TurnTerminal::Interrupted { .. } => {
                log::info!(
                    "[subagent] child {} turn {} cancelled; answer recoverable from child DB, no parent retrigger",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
            TurnTerminal::Failed { .. } => (SubagentTerminalKind::Failed, "error", 1),
        };
        let answer = self
            .owners
            .db()
            .read_blocking({
                let session_id = notice.session_id.clone();
                let turn_id = notice.turn_id.clone();
                move |conn| qaqh_session::db::view::turn_answer_text(conn, &session_id, &turn_id)
            })
            .unwrap_or_default();
        let name = child.name.clone();
        let header = if matches!(kind, SubagentTerminalKind::Failed) {
            format!("subagent '{name}' failed (exit={exit})")
        } else {
            format!("subagent '{name}' completed")
        };
        let body = if answer.trim().is_empty() {
            notice.error.clone().unwrap_or_default()
        } else {
            answer
        };
        let text = format!(
            "<qaqh_subagent_result name=\"{name}\" state=\"{state_tag}\" exit=\"{exit}\">\n{header}\n{body}\n</qaqh_subagent_result>"
        );
        let message_id = format!("subagent-result:{}:{}", notice.session_id, notice.turn_id);
        let envelope = InterAgentEnvelope {
            message_id: message_id.clone(),
            root_session_id: child.team_id.clone(),
            author: notice.session_id.clone(),
            recipient: parent.clone(),
            other_recipients: vec![],
            task_id: None,
            reply_to: Some(trigger.message_id.clone()),
            causation_id: None,
            delivery: InterAgentDelivery::Queue,
            created_at_ms: unix_ms(),
        };
        let input = SessionTurnInput {
            text,
            message_id: Some(message_id),
            input_purpose: qaqh_protocol::InputPurpose::TriggerTurn,
            inter_agent: Some(envelope),
            subagent_terminal: Some(SubagentTerminalView {
                child_session_id: qaqh_protocol::SessionId::new(notice.session_id.clone())
                    .expect("child session ids are registry-generated"),
                parent_call_id: qaqh_protocol::ToolCallId::new(trigger.message_id)
                    .expect("trigger message ids are kernel-generated"),
                terminal: kind,
            }),
            ..Default::default()
        };
        if let Err(error) = self.dispatch(&parent, &InternalSessionCommand::SendInput(input)) {
            log::warn!(
                "[subagent] terminal return to parent {parent} failed: {error}; answer recoverable from child {} turn {}",
                notice.session_id,
                notice.turn_id
            );
        } else {
            log::info!(
                "[subagent] terminal return delivered to parent {parent} (child={}, state={state_tag})",
                notice.session_id
            );
        }
    }
}
