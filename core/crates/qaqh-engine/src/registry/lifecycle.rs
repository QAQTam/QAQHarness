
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
        capabilities: &qaqh_config_schema::provider::ModelCapabilities,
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

        let (error_code, error_message) = match notice.terminal {
            TurnTerminal::Completed => {
                log::info!(
                    "[team] child {} turn {} completed silently; explicit send_message owns completion delivery",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
            TurnTerminal::Cancelled { .. } | TurnTerminal::Interrupted { .. } => {
                log::info!(
                    "[team] child {} turn {} cancelled; answer recoverable from child DB, no parent retrigger",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
            TurnTerminal::Failed { code, message } => (code, message),
        };
        let trace_section = self
            .owners
            .db()
            .read_blocking({
                let session_id = notice.session_id.clone();
                let turn_id = notice.turn_id.clone();
                move |conn| qaqh_session::db::view::turn_tool_call_trace(conn, &session_id, &turn_id)
            })
            .map(|entries| format_tool_call_trace(&entries))
            .unwrap_or_else(|error| {
                log::error!(
                    "[team] tool call trace query failed for {} turn {}: {error}",
                    notice.session_id,
                    notice.turn_id
                );
                format!("tool_calls: (trace unavailable: {error})")
            });
        let name = child.name.clone();
        let error_text = if error_message.trim().is_empty() {
            notice.error.clone().unwrap_or_default()
        } else {
            error_message
        };
        let text = format!(
            "<qaqh_teammate_result name=\"{name}\" state=\"error\" exit=\"1\">\nteammate '{name}' failed (exit=1)\nsession_id: {}\nturn_id: {}\nerror_code: {error_code}\nerror: {error_text}\n{trace_section}\n</qaqh_teammate_result>",
            notice.session_id, notice.turn_id
        );
        let message_id = format!("teammate-result:{}:{}", notice.session_id, notice.turn_id);
        let envelope = InterAgentEnvelope {
            message_id: message_id.clone(),
            root_session_id: child.team_id.clone(),
            author: notice.session_id.clone(),
            recipient: parent.clone(),
            other_recipients: vec![],
            task_id: None,
            reply_to: Some(trigger.message_id.clone()),
            causation_id: None,
            delivery: InterAgentDelivery::Interject,
            created_at_ms: unix_ms(),
        };
        let input = SessionTurnInput {
            text,
            message_id: Some(message_id),
            input_purpose: qaqh_protocol::InputPurpose::Interject,
            inter_agent: Some(envelope),
            subagent_terminal: Some(SubagentTerminalView {
                child_session_id: qaqh_protocol::SessionId::new(notice.session_id.clone())
                    .expect("child session ids are registry-generated"),
                parent_call_id: qaqh_protocol::ToolCallId::new(trigger.message_id)
                    .expect("trigger message ids are kernel-generated"),
                terminal: SubagentTerminalKind::Failed,
            }),
            ..Default::default()
        };
        if let Err(error) = self.dispatch(&parent, &InternalSessionCommand::SendInput(input)) {
            log::warn!(
                "[team] terminal return to head {parent} failed: {error}; trace recoverable from child {} turn {}",
                notice.session_id,
                notice.turn_id
            );
        } else {
            log::info!(
                "[team] failure interject delivered to head {parent} (child={}, code={error_code})",
                notice.session_id
            );
        }
    }
}

const MAX_TRACE_ENTRIES: usize = 32;
const MAX_TRACE_ARGS_BYTES: usize = 200;

fn format_tool_call_trace(entries: &[qaqh_session::db::view::TurnToolCallTraceEntry]) -> String {
    if entries.is_empty() {
        return "tool_calls: (none)".to_string();
    }
    let omitted = entries.len().saturating_sub(MAX_TRACE_ENTRIES);
    let shown = &entries[omitted..];
    let mut out = String::from("tool_calls:");
    if omitted > 0 {
        out.push_str(&format!("\n- ... ({omitted} earlier call(s) omitted)"));
    }
    for entry in shown {
        out.push_str(&format!("\n- {} [{}]", entry.tool_name, entry.status));
        if let Some(args) = entry.args_json.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let single_line = args.replace(['\r', '\n'], " ");
            out.push(' ');
            out.push_str(&truncate_utf8_bytes(&single_line, MAX_TRACE_ARGS_BYTES));
        }
    }
    out
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...(truncated)", &text[..end])
}
