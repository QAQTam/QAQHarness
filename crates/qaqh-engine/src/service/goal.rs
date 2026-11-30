
use qaqh_core_vocab::GoalStatus;
use qaqh_ringing_v3::GoalView;
use qaqh_session::db::goals::{self, GoalUpdate};

use crate::error::{QaqhError, QaqhResult, RejectionCode};
use crate::service::QaqhService;

pub(crate) fn goals_config() -> qaqh_config::config::GoalsConfig {
    qaqh_config::watch::authoritative()
        .map(|cfg| cfg.goals.clone())
        .unwrap_or_default()
}

pub(crate) fn publish_goal(service: &QaqhService, session_id: &str, goal: Option<GoalView>) {
    service
        .owners()
        .get_or_create(session_id)
        .publish(qaqh_ringing_v3::SessionEvent::GoalUpdated {
            session_id: qaqh_core_vocab::SessionId::new(session_id.to_string())
                .expect("registry session ids are kernel-generated"),
            goal,
        });
}

fn db_error(operation: &'static str, error: qaqh_session::db::DbError) -> QaqhError {
    match error {
        qaqh_session::db::DbError::GoalExists { session_id } => QaqhError::rejected(
            RejectionCode::GoalExists,
            format!(
                "session {session_id} already has an unfinished goal; complete or clear it first"
            ),
        ),
        qaqh_session::db::DbError::NoGoal { session_id } => QaqhError::rejected(
            RejectionCode::NoGoal,
            format!("session {session_id} has no goal"),
        ),
        other => QaqhError::context(operation, other),
    }
}

impl QaqhService {

    pub fn set_goal(
        &self,
        session_id: &str,
        objective: Option<&str>,
        status: Option<GoalStatus>,
        token_budget: Option<Option<u64>>,
    ) -> QaqhResult<GoalView> {
        let config = goals_config();
        if !config.enabled {
            return Err(QaqhError::invalid("goals feature is disabled"));
        }
        let objective = objective.map(str::trim).filter(|text| !text.is_empty());
        if let Some(Some(budget)) = token_budget {
            if budget == 0 {
                return Err(QaqhError::invalid("goal token budget must be positive"));
            }
            if let Some(max) = config.max_token_budget
                && budget > max
            {
                return Err(QaqhError::invalid(format!(
                    "goal token budget {budget} exceeds the configured maximum {max}"
                )));
            }
        }

        let db = self.owners().db();

        let existing = db
            .read_blocking({
                let session_id = session_id.to_string();
                move |conn| goals::resolve_goal(conn, &session_id)
            })
            .map_err(|error| db_error("goal.set", error))?;

        let row = match objective {
            Some(objective) => {

                let session = match &existing {
                    Some(row) => row.session_id.clone(),
                    None => db
                        .read_blocking({
                            let session_id = session_id.to_string();
                            move |conn| {
                                qaqh_session::db::handoff::handoff_chain_root(conn, &session_id)
                            }
                        })
                        .map_err(|error| db_error("goal.set", error))?,
                };
                let objective = objective.to_string();

                let create_budget = token_budget.flatten().or(config.max_token_budget);
                let update = GoalUpdate {
                    objective: Some(objective.clone()),
                    status,
                    token_budget,
                };
                let expected = existing.as_ref().map(|row| row.goal_id.clone());
                let outcome = db
                    .write_blocking(move |conn| {
                        if expected.is_none() {
                            let goal_id = crate::generate_ulid();
                            goals::create_goal(conn, &session, &goal_id, &objective, create_budget)
                                .map(Some)
                        } else {
                            goals::update_goal(conn, &session, &update, expected.as_deref())
                        }
                    })
                    .map_err(|error| db_error("goal.set", error))?;
                outcome.ok_or_else(|| {
                    QaqhError::rejected(
                        RejectionCode::NoGoal,
                        format!(
                            "session {session_id} goal changed concurrently; re-read and retry"
                        ),
                    )
                })?
            }
            None => {
                let Some(existing) = existing else {
                    return Err(QaqhError::rejected(
                        RejectionCode::NoGoal,
                        format!("session {session_id} has no goal"),
                    ));
                };
                let session = existing.session_id.clone();
                let expected = existing.goal_id.clone();
                let update = GoalUpdate {
                    objective: None,
                    status,
                    token_budget,
                };
                db.write_blocking(move |conn| {
                    goals::update_goal(conn, &session, &update, Some(&expected))
                })
                .map_err(|error| db_error("goal.set", error))?
                .ok_or_else(|| {
                    QaqhError::rejected(
                        RejectionCode::NoGoal,
                        format!(
                            "session {session_id} goal changed concurrently; re-read and retry"
                        ),
                    )
                })?
            }
        };

        let view = goals::goal_view(&row);
        publish_goal(self, session_id, Some(view.clone()));

        if row.status == GoalStatus::Active {

            self.root_directory()
                .with_tree(session_id, |registry| {
                    registry.continue_goal_if_idle(session_id);
                })
                .map_err(QaqhError::message)?;
        }
        Ok(view)
    }

    pub fn clear_goal(&self, session_id: &str) -> QaqhResult<bool> {
        let row = self
            .owners()
            .db()
            .write_blocking({
                let session_id = session_id.to_string();
                move |conn| {
                    let root = qaqh_session::db::handoff::handoff_chain_root(conn, &session_id)?;
                    goals::delete_goal(conn, &root)
                }
            })
            .map_err(|error| db_error("goal.clear", error))?;
        let cleared = row.is_some();
        if cleared {
            publish_goal(self, session_id, None);
        }
        Ok(cleared)
    }
}
