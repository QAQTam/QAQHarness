
use std::sync::Arc;

use crate::actors::command::InternalSessionCommand;
use crate::actors::directory::RootDirectory;
use crate::actors::root_actor::RootMsg;
use crate::error::QaqhResult;

impl RootDirectory {

    #[doc(hidden)]
    pub fn set_message_quota_limits(&self, in_flight_per_pair: u64, outbound_per_sender: u64) {
        for (_, tree) in self.all_trees() {
            tree.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_message_quota_limits(in_flight_per_pair, outbound_per_sender);
        }
    }

    pub(crate) fn loops_for_tree(
        self: &Arc<Self>,
        session_id: &str,
    ) -> QaqhResult<Vec<Arc<crate::session_loop::SessionLoop>>> {
        self.with_tree_read(session_id, |registry| registry.loops_for_tree(session_id))
    }

    pub(crate) fn close_tree_of(self: &Arc<Self>, session_id: &str) -> QaqhResult<()> {
        self.with_tree(session_id, |registry| {
            registry.close(session_id);
        })
    }

    pub(crate) fn sweep_active_goals(self: &Arc<Self>) -> Vec<String> {
        let active = self
            .owners
            .db()
            .read_blocking(|conn| qaqh_session::db::goals::active_goals(conn))
            .unwrap_or_else(|error| {
                log::warn!("[goal] active goal scan failed: {error}");
                Vec::new()
            });
        let mut continued = Vec::new();
        for goal in active {
            let Ok(root) = self.root_of(&goal.session_id) else {
                continue;
            };
            let Ok(handle) = self.ensure_tree(&root) else {
                continue;
            };
            let tree = handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tree
                .clone();
            let ids = tree
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .sweep_active_goals(std::slice::from_ref(&goal));
            continued.extend(ids);
        }
        continued
    }

    pub(crate) async fn sweep_handoff_forks(self: &Arc<Self>) -> Vec<String> {
        let now = crate::registry::handoff_fork::now_unix_ms();
        let due = self
            .owners
            .db()
            .read_blocking(|conn| {
                Ok::<_, qaqh_session::db::DbError>(
                    qaqh_session::db::handoff::sealed_handoff_sessions(conn)?
                        .into_iter()
                        .filter(|(_, sealed_at_ms)| {
                            sealed_at_ms + crate::handoff::FORK_DELAY_MS as i64 <= now
                        })
                        .map(|(session_id, _)| session_id)
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_else(|error| {
                log::warn!("[handoff-fork] sealed scan failed: {error}");
                Vec::new()
            });
        let mut forked = Vec::new();
        for sealed in due {
            match self.fork_handoff_successor(&sealed).await {
                Ok(Some(successor)) => {
                    log::info!("[handoff-fork] sweep forked {sealed} → {successor}");
                    forked.push(successor);
                }
                Ok(None) => {}
                Err(error) => log::warn!("[handoff-fork] sweep fork for {sealed} failed: {error}"),
            }
        }
        forked
    }

    pub(crate) async fn fork_handoff_successor(
        self: &Arc<Self>,
        sealed_session_id: &str,
    ) -> Result<Option<String>, String> {
        let Some(snapshot) = crate::registry::handoff_fork::fork_snapshot(&self.owners, sealed_session_id)?
        else {
            return Ok(None);
        };
        let successor_id = format!("ses_{}", crate::generate_ulid());
        let title = crate::registry::handoff_fork::successor_title(
            &snapshot.work_summary,
            &snapshot.doc,
        );

        let sealed_parent = self
            .owners
            .session_parent(&snapshot.sealed)
            .map_err(|error| error.to_string())?;
        let row = qaqh_session::db::sessions::NewSession {
            session_id: successor_id.clone(),
            parent_session_id: sealed_parent,
            title,

            title_source: Some("auto".to_string()),
            cwd: snapshot.cwd.clone(),
            model: snapshot
                .model_selection
                .as_ref()
                .map(|selection| selection.model_id.clone()),
            tool_mode: snapshot.tool_mode.clone(),
            model_selection: snapshot.model_selection.clone(),
            custom_tools: snapshot.custom_tools.clone(),
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        };
        let Some(outcome) = self
            .owners
            .db()
            .write_blocking({
                let from_session = snapshot.sealed.clone();
                let chain_root = snapshot.root.clone();
                move |conn| {
                    qaqh_session::db::handoff::create_handoff_successor(conn, &row, &from_session, &chain_root)
                }
            })
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };

        let member = outcome
            .advanced_member
            .map(crate::team::MemberIdentity::from);
        if let Some(member) = member.clone() {
            for (_, tree) in self.all_trees() {
                let mut guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.teams.advance_head(&member.member_id, &successor_id);
            }
            log::info!(
                "[team] member {} head advanced {} → {}",
                member.member_id,
                snapshot.sealed,
                successor_id
            );
            let sealed_session_id = qaqh_protocol::SessionId::new(snapshot.sealed.clone())
                .map_err(|error| format!("sealed session id: {error}"))?;
            let successor_session_id = qaqh_protocol::SessionId::new(successor_id.clone())
                .map_err(|error| format!("successor id: {error}"))?;
            let event = qaqh_protocol::SessionEvent::MemberSessionAdvanced {
                team_id: member.team_id,
                member_id: member.member_id,
                name: member.name,
                previous_session_id: sealed_session_id,
                new_session_id: successor_session_id,
            };
            self.owners
                .get_or_create(&snapshot.sealed)
                .publish(event.clone());
            self.owners.get_or_create(&successor_id).publish(event);
        }

        let seed_approvals = self.snapshot_session_approvals(&snapshot.sealed).await;
        if let Err(error) = self
            .ensure_loaded_with_approvals(&successor_id, seed_approvals)
            .await
        {
            if let Some(ref member) = member {
                self.revert_member_head(member, &successor_id, &snapshot.sealed);
            }
            let rolled_back = self
                .owners
                .db()
                .write_blocking({
                    let successor = successor_id.clone();
                    move |conn| {
                        qaqh_session::db::sessions::delete_session_tree(conn, &successor)?;
                        Ok::<_, qaqh_session::db::DbError>(())
                    }
                })
                .is_ok();
            return Err(format!(
                "handoff fork spawn failed for {successor_id} (row rolled back: {rolled_back}): {error}"
            ));
        }

        let inherited_todos = self
            .owners
            .db()
            .read_blocking({
                let successor = successor_id.clone();
                move |conn| qaqh_session::db::todos::load(conn, &successor)
            })
            .map_err(|error| format!("load inherited todos for {successor_id}: {error}"))?;
        let mut text = crate::handoff::format_successor_message(
            &snapshot.sealed,
            &snapshot.doc,
            &snapshot.files,
            snapshot.handoff_path.as_deref(),
        );
        if let Some((items, state)) = inherited_todos
            && !items.is_empty()
            && !state.archived
        {
            text.push_str(&format_inherited_todos(&items));
        }
        let mut input = crate::session_input::SessionTurnInput {
            text,
            message_id: Some(format!("handoff-doc:{}:{}", snapshot.sealed, snapshot.turn_id)),
            input_purpose: qaqh_protocol::InputPurpose::TriggerTurn,
            as_system: false,
            ..Default::default()
        };
        if member
            .as_ref()
            .is_some_and(|member| member.reply_to_member_id.is_some())
        {
            let sealed = snapshot.sealed.clone();
            let sealing_turn = snapshot.turn_id.clone();
            let view = self
                .owners
                .db()
                .read_blocking(move |conn| {
                    qaqh_session::db::view::turn_inter_agent_view(conn, &sealed, &sealing_turn)
                })
                .ok()
                .flatten();
            if let Some(view) = view {
                let team_id = member
                    .as_ref()
                    .map(|member| member.team_id.clone())
                    .unwrap_or_default();
                input.inter_agent = Some(crate::session_input::InterAgentEnvelope {
                    message_id: view.message_id.clone(),
                    root_session_id: team_id,
                    author: snapshot.sealed.clone(),
                    recipient: successor_id.clone(),
                    other_recipients: vec![],
                    task_id: view.task_id.clone(),
                    reply_to: view.reply_to.clone(),
                    causation_id: None,
                    delivery: crate::session_input::InterAgentDelivery::Trigger,
                    created_at_ms: crate::registry::handoff_fork::now_unix_ms(),
                });
            }
        }
        if let Err(error) = self
            .dispatch(&successor_id, InternalSessionCommand::SendInput(input))
            .await
        {
            log::error!(
                "[handoff-fork] doc delivery to {successor_id} failed (chain live, session awaits manual continue): {error}"
            );
        }

        let sealed_session_id = qaqh_protocol::SessionId::new(snapshot.sealed.clone())
            .map_err(|error| format!("sealed session id: {error}"))?;
        let successor_session_id = qaqh_protocol::SessionId::new(successor_id.clone())
            .map_err(|error| format!("successor id: {error}"))?;
        let turn_id = qaqh_protocol::TurnId::new(snapshot.turn_id.clone())
            .map_err(|error| format!("sealing turn id: {error}"))?;
        let summary = qaqh_protocol::ContentRef::Inline {
            text: snapshot.work_summary,
        };
        let at_ms = crate::registry::handoff_fork::now_unix_ms().max(0) as u64;
        let make_event = |session_id: &qaqh_protocol::SessionId| qaqh_protocol::SessionEvent::HandoffSealed {
            session_id: session_id.clone(),
            sealed_session_id: sealed_session_id.clone(),
            successor_session_id: successor_session_id.clone(),
            turn_id: turn_id.clone(),
            summary: summary.clone(),
            at_ms,
        };
        self.owners
            .get_or_create(&snapshot.sealed)
            .publish(make_event(&sealed_session_id));
        self.owners
            .get_or_create(&successor_id)
            .publish(make_event(&successor_session_id));
        log::info!(
            "[handoff-fork] {} forked successor {} (chain root {})",
            snapshot.sealed,
            successor_id,
            snapshot.root
        );
        Ok(Some(successor_id))
    }

    fn revert_member_head(
        &self,
        member: &crate::team::MemberIdentity,
        from_head: &str,
        to_head: &str,
    ) {
        let team_id = member.team_id.clone();
        let member_id = member.member_id.clone();
        let expected = from_head.to_string();
        let target = to_head.to_string();
        let now = crate::registry::handoff_fork::now_unix_ms();
        let closure_member = member_id.clone();
        if self
            .owners
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::team::member_advance_head(
                    conn,
                    &team_id,
                    &closure_member,
                    &expected,
                    &target,
                    now,
                )
                .map_err(qaqh_session::db::DbError::Corrupt)
            })
            .is_ok()
        {
            for (_, tree) in self.all_trees() {
                let mut guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.teams.advance_head(&member_id, to_head);
            }
        }
    }

    pub(crate) fn unload_idle_sessions(&self, idle_secs: u64) -> Vec<String> {
        let mut unloaded = Vec::new();
        let mut emptied = Vec::new();
        for (handle, tree) in self.all_trees() {
            let mut guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            unloaded.extend(guard.unload_idle_sessions(idle_secs));
            if guard.is_empty() {
                emptied.push(handle);
            }
        }
        for handle in emptied {
            if self
                .owners
                .peek(handle.root_id.as_str())
                .is_some_and(|owner| owner.subscriber_count() > 0)
            {
                continue;
            }
            self.owners.take_session(handle.root_id.as_str());
            let _ = handle.tx.try_send(RootMsg::Shutdown);
            self.detach_root(&handle.root_id);
        }
        unloaded
    }

    pub(crate) async fn shutdown_all(&self) {
        for (handle, _) in self.all_trees() {
            handle.unload_tree().await;
            let _ = handle.tx.try_send(RootMsg::Shutdown);
        }
        self.exec_sessions.shutdown();

        self.owners.shutdown_checkpoint();
    }
}

fn format_inherited_todos(items: &[qaqh_session::db::todos::TodoRow]) -> String {
    let mut out = String::from(
        "\n\n## Inherited todo list (system state; update via `todo_update` with numeric `id`)\n",
    );
    for item in items {
        let marker = match item.status.as_str() {
            "in_progress" => "[~]",
            "completed" => "[x]",
            "cancelled" => "[-]",
            _ => "[ ]",
        };
        out.push_str(&format!("- {} {marker} {}", item.todo_id, item.title));
        if !item.description.is_empty() {
            out.push_str(&format!(" | {}", item.description));
        }
        if let Some(evidence) = item
            .evidence
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            out.push_str(&format!(" | evidence: {evidence}"));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_inherited_todos_renders_ids_status_and_evidence() {
        let rendered = format_inherited_todos(&[
            qaqh_session::db::todos::TodoRow {
                todo_id: "01".into(),
                title: "first".into(),
                description: "desc".into(),
                status: "completed".into(),
                evidence: Some("verified".into()),
            },
            qaqh_session::db::todos::TodoRow {
                todo_id: "02".into(),
                title: "second".into(),
                description: String::new(),
                status: "in_progress".into(),
                evidence: None,
            },
        ]);
        assert!(rendered.contains("## Inherited todo list"));
        assert!(rendered.contains("- 01 [x] first | desc | evidence: verified"));
        assert!(rendered.contains("- 02 [~] second"));
    }
}
