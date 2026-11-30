
use super::*;

use qaqh_agent_runtime::session_loop::TurnTerminalNotice;
use qaqh_core_vocab::GoalStatus;
use qaqh_core_vocab::TurnTerminal;
use qaqh_session::db::goals::{self, GoalRow, GoalUpdate};

use crate::actors::InternalSessionCommand;

pub(crate) const GOAL_CONTINUATION_MARKER: &str = "<qaqh_goal_continuation";

const CONTINUATION_TEMPLATE: &str = include_str!("../../templates/goal_continuation.md");

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn continuation_prompt(goal: &GoalRow) -> String {
    let budget = goal
        .token_budget
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".to_string());
    let remaining = goal
        .token_budget
        .map(|v| v.saturating_sub(goal.tokens_used).to_string())
        .unwrap_or_else(|| "unbounded".to_string());
    CONTINUATION_TEMPLATE
        .replace("{{goal_id}}", &escape_xml(&goal.goal_id))
        .replace("{{objective}}", &escape_xml(&goal.objective))
        .replace("{{tokens_used}}", &goal.tokens_used.to_string())
        .replace("{{token_budget}}", &budget)
        .replace("{{remaining_tokens}}", &remaining)
}

fn goals_enabled() -> bool {
    qaqh_config::watch::authoritative()
        .map(|cfg| cfg.goals.enabled)
        .unwrap_or(true)
}

impl AgentRegistry {

    fn read_goal(&self, session_id: &str) -> Option<GoalRow> {
        let query_id = session_id.to_string();
        self.owners
            .db()
            .read_blocking(move |conn| goals::resolve_goal(conn, &query_id))
            .unwrap_or_else(|error| {
                log::warn!("[goal] read goal for {session_id} failed: {error}");
                None
            })
    }

    fn publish_goal(&self, session_id: &str, goal: Option<goals::GoalRow>) {
        let view = goal.as_ref().map(goals::goal_view);
        self.owners
            .get_or_create(session_id)
            .publish(qaqh_ringing_v3::SessionEvent::GoalUpdated {
                session_id: qaqh_core_vocab::SessionId::new(session_id.to_string())
                    .expect("registry session ids are kernel-generated"),
                goal: view,
            });
    }

    fn deliver_continuation(&mut self, goal: &GoalRow) {
        let root = goal.session_id.clone();
        let head = self.owners.db().read_blocking(move |conn| {
            let head = qaqh_session::db::handoff::handoff_chain_head(conn, &root)?;
            let sealed = qaqh_session::db::handoff::session_handed_off(conn, &head)?;
            Ok::<_, qaqh_session::db::DbError>((head, sealed))
        });

        let (head, sealed) = match head {
            Ok(pair) => pair,
            Err(error) => {
                log::warn!(
                    "[goal] chain head resolve for {} failed: {error}",
                    goal.session_id
                );
                return;
            }
        };
        if sealed {
            log::info!("[goal] chain head {head} is sealed (handoff); awaiting successor session");
            return;
        }
        let input = qaqh_agent_runtime::session_input::SessionTurnInput {
            text: continuation_prompt(goal),
            message_id: Some(format!(
                "goal-cont:{}:{}",
                goal.goal_id,
                crate::generate_ulid()
            )),
            input_purpose: qaqh_ringing_v3::InputPurpose::TriggerTurn,
            as_system: true,
            ..Default::default()
        };

        if !self.owns_tree_of(&head) {
            let Some(directory) = self.directory.get() else {
                log::warn!("[goal] cross-tree continuation for {head} requires the root directory");
                return;
            };

            let directory = std::sync::Arc::clone(directory);
            let head_for_task = head.clone();
            let goal_id = goal.goal_id.clone();
            let chain_root = goal.session_id.clone();
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                log::warn!(
                    "[goal] cross-tree continuation for {head} needs the daemon runtime; next sweep retries"
                );
                return;
            };
            runtime.spawn(async move {
                match directory
                    .dispatch(&head_for_task, InternalSessionCommand::SendInput(input))
                    .await
                {
                    Ok(()) => log::info!(
                        "[goal] continuation delivered cross-tree to {head_for_task} (goal={goal_id}, chain root={chain_root})"
                    ),
                    Err(error) => {
                        log::warn!("[goal] continuation to {head_for_task} failed: {error}")
                    }
                }
            });
            return;
        }
        if let Err(error) = self.ensure_loaded_for_command(&head) {
            log::warn!("[goal] continuation load for {head} failed: {error}");
            return;
        }
        let Some(instance) = self.instances.get(&head) else {
            return;
        };
        match instance.loop_.send_input(input) {
            Ok(()) => log::info!(
                "[goal] continuation delivered to {head} (goal={}, chain root={})",
                goal.goal_id,
                goal.session_id
            ),
            Err(error) => log::warn!("[goal] continuation to {head} failed: {error}"),
        }
    }

    pub fn continue_goal_if_idle(&mut self, session_id: &str) {
        if self.shutting_down || !goals_enabled() {
            return;
        }
        let Some(goal) = self.read_goal(session_id) else {
            return;
        };
        if goal.status != GoalStatus::Active {
            return;
        }
        self.deliver_continuation(&goal);
    }

    pub(crate) fn route_goal_terminal(&mut self, notice: &TurnTerminalNotice) {
        if self.shutting_down || !goals_enabled() {
            return;
        }

        if self
            .owners
            .session_parent(&notice.session_id)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        let Some(goal) = self.read_goal(&notice.session_id) else {
            return;
        };
        if goal.status != GoalStatus::Active {
            return;
        }

        if matches!(notice.terminal, TurnTerminal::Cancelled { .. }) {
            log::info!(
                "[goal] turn cancelled; audit/re-trigger deferred to sweep (session={})",
                notice.session_id
            );
            return;
        }

        let session_id = notice.session_id.clone();
        let turn_id = notice.turn_id.clone();
        let facts = self.owners.db().read_blocking(move |conn| {
            let outcome =
                qaqh_session::db::turns::turn_outcome_and_elapsed(conn, &session_id, &turn_id)?;
            let tool_count = qaqh_session::db::turns::turn_tool_count(conn, &turn_id)?;
            let answer = qaqh_session::db::view::turn_answer_text(conn, &session_id, &turn_id)?;
            let input = qaqh_session::db::view::turn_input_text(conn, &session_id, &turn_id)?;
            Ok::<_, qaqh_session::db::DbError>((outcome, tool_count, answer, input))
        });
        let Ok((outcome, tool_count, answer, input)) = facts else {
            log::warn!(
                "[goal] turn facts read failed for {} turn {}: {:?}",
                notice.session_id,
                notice.turn_id,
                facts.err()
            );
            return;
        };

        if matches!(notice.terminal, TurnTerminal::Failed { .. }) {
            self.set_goal_status(&goal, GoalStatus::Blocked);
            log::warn!(
                "[goal] turn failed; goal {} blocked (session={})",
                goal.goal_id,
                notice.session_id
            );
            return;
        }

        let tokens = match &outcome {
            Some((qaqh_core_vocab::TurnTerminal::Interrupted { .. }, _, _)) => 0,
            Some((_, usage, _)) => usage
                .map(|u| u.input_tokens.saturating_add(u.output_tokens))
                .unwrap_or(0),
            None => 0,
        };
        let elapsed_ms = outcome
            .as_ref()
            .map(|(_, _, ms)| (*ms).max(0) as u64)
            .unwrap_or(0);
        let accounted = self.owners.db().write_blocking({
            let session_id = goal.session_id.clone();
            let goal_id = goal.goal_id.clone();
            move |conn| goals::account_usage(conn, &session_id, &goal_id, tokens, elapsed_ms)
        });
        match accounted {
            Ok(Some(row)) if row.status == GoalStatus::BudgetLimited => {

                self.publish_goal(&notice.session_id, Some(row.clone()));
                let root = row.session_id.clone();
                if notice.session_id != root {
                    self.publish_goal(&root, Some(row));
                }
                log::info!(
                    "[goal] budget exhausted; goal {} budget_limited (session={})",
                    goal.goal_id,
                    notice.session_id
                );
                return;
            }
            Ok(Some(row)) => {
                self.publish_goal(&notice.session_id, Some(row.clone()));
                let root = row.session_id.clone();
                if notice.session_id != root {
                    self.publish_goal(&root, Some(row));
                }
            }
            Ok(None) => return,
            Err(error) => {
                log::warn!(
                    "[goal] accounting failed for {}: {error}",
                    notice.session_id
                );
                return;
            }
        }

        let automatic = input.contains(GOAL_CONTINUATION_MARKER);
        let empty = answer.trim().is_empty() && tool_count == 0;
        let audited = self.owners.db().write_blocking({
            let session_id = goal.session_id.clone();
            let goal_id = goal.goal_id.clone();
            move |conn| goals::note_empty_turn(conn, &session_id, &goal_id, automatic && empty)
        });
        match audited {
            Ok(Some(row)) if row.status == GoalStatus::Blocked => {
                self.publish_goal(&notice.session_id, Some(row.clone()));
                let root = row.session_id.clone();
                if notice.session_id != root {
                    self.publish_goal(&root, Some(row));
                }
                log::warn!(
                    "[goal] 3 consecutive empty continuations; goal {} blocked (session={})",
                    goal.goal_id,
                    notice.session_id
                );
                return;
            }
            Ok(Some(row)) => {
                if row.status != GoalStatus::Active {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => {
                log::warn!(
                    "[goal] empty audit failed for {}: {error}",
                    notice.session_id
                );
                return;
            }
        }

        self.continue_goal_if_idle(&notice.session_id);
    }

    fn set_goal_status(&mut self, goal: &GoalRow, status: GoalStatus) {
        let session = goal.session_id.clone();
        let expected = goal.goal_id.clone();
        let update = GoalUpdate {
            status: Some(status),
            ..Default::default()
        };
        let outcome = self.owners.db().write_blocking(move |conn| {
            goals::update_goal(conn, &session, &update, Some(&expected))
        });
        match outcome {
            Ok(Some(row)) => self.publish_goal(&row.session_id.clone(), Some(row)),
            Ok(None) => {}
            Err(error) => log::warn!(
                "[goal] status update failed for {}: {error}",
                goal.session_id
            ),
        }
    }

    pub fn sweep_active_goals(&mut self, goals: &[GoalRow]) -> Vec<String> {
        if self.shutting_down || !goals_enabled() {
            return Vec::new();
        }
        let mut continued = Vec::new();
        for goal in goals {
            let head = self
                .owners
                .db()
                .read_blocking({
                    let root = goal.session_id.clone();
                    move |conn| qaqh_session::db::handoff::handoff_chain_head(conn, &root)
                })
                .unwrap_or_else(|_| goal.session_id.clone());
            let busy = if self.owns_tree_of(&head) {
                self.instances.get(&head).is_some_and(|instance| {
                    instance.loop_.activity_state() != qaqh_core_vocab::ActivityState::Idle
                        || instance.loop_.pending_inputs() > 0
                })
            } else {
                self.directory
                    .get()
                    .is_some_and(|directory| directory.session_is_busy(&head))
            };
            if busy {
                continue;
            }
            self.deliver_continuation(goal);
            continued.push(goal.session_id.clone());
        }
        continued
    }
}
