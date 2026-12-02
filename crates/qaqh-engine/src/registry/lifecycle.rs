
use super::*;

impl AgentRegistry {
    pub(crate) fn forget_sessions(&mut self, ids: &[String]) {
        for id in ids {
            self.agent_catalog.remove(id);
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
        self.supervisor
            .descendants_postorder(root)
            .into_iter()
            .chain(std::iter::once(root.to_string()))
            .filter_map(|id| {
                self.instances
                    .get(&id)
                    .map(|instance| Arc::clone(&instance.loop_))
            })
            .collect()
    }

    pub fn close(&mut self, session_id: &str) {
        let descendants = self.supervisor.descendants_postorder(session_id);
        for child in descendants {
            self.finish_for_unload(&child);
            self.supervisor.unlink(&child);
        }

        self.finish_for_unload(session_id);
        self.supervisor.unlink(session_id);
    }

    pub(crate) fn unload_own_tree(&mut self) {
        if self.root.is_empty() {

            return;
        }
        let root = self.root.clone();
        let descendants = self.supervisor.descendants_postorder(&root);
        self.close(&root);
        for id in descendants.iter().chain(std::iter::once(&root)) {
            self.owners.take_session(id);
        }
    }

    pub(super) fn finish_for_unload(&mut self, session_id: &str) {
        self.set_agent_residency(session_id, ListedAgentResidency::Unloaded);
        if let Some(instance) = self.instances.remove(session_id) {
            instance.shutdown();
        }
    }

    pub(super) fn cancel_subagent_children(&mut self, parent: &str) {
        let children = self.children_of(parent);
        for child in children {
            let delivered = self
                .instances
                .get(&child)
                .is_some_and(|instance| instance.loop_.cancel_turn(None));
            log::info!(
                "[subagent] parent cancel {parent} propagated to child {child} (delivered={delivered})"
            );

            self.cancel_subagent_children(&child);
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
                if !(loop_.activity_state() == qaqh_protocol::ActivityState::Idle
                    && loop_.idle_secs() >= idle_secs)
                {
                    return None;
                }

                let busy_child = self
                    .supervisor
                    .descendants_postorder(session_id)
                    .into_iter()
                    .any(|child| {
                        self.instances.get(&child).is_some_and(|instance| {
                            instance.loop_.activity_state()
                                != qaqh_protocol::ActivityState::Idle
                                || instance.loop_.turn_inflight()
                        })
                    });
                (!busy_child).then(|| session_id.clone())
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

            let descendants = self.supervisor.descendants_postorder(&session_id);
            self.close(&session_id);

            for child in descendants.iter().chain(std::iter::once(&session_id)) {
                self.release_unwatched_owner(child);
            }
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

        let mut roots: Vec<String> = self
            .instances
            .keys()
            .filter(|session_id| {
                self.supervisor
                    .parent_of(session_id)
                    .is_none_or(|parent| !self.instances.contains_key(&parent))
            })
            .cloned()
            .collect();
        roots.sort();
        for session_id in roots {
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
        let Ok(Some(parent)) = self.owners.session_parent(&notice.session_id) else {
            return;
        };
        let Some(child) = self.agent_catalog.get_by_id(&notice.session_id).cloned() else {
            return;
        };
        let Some(parent_meta) = self.agent_catalog.get_by_id(&parent).cloned() else {
            return;
        };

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
        let name = child.role.clone().unwrap_or_else(|| {
            child
                .agent_path
                .as_str()
                .rsplit('/')
                .next()
                .unwrap_or("subagent")
                .to_string()
        });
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
            root_session_id: child.root_session_id.as_str().to_string(),
            author: child.agent_path.as_str().to_string(),
            recipient: parent_meta.agent_path.as_str().to_string(),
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
