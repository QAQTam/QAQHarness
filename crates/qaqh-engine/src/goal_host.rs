
use qaqh_core_vocab::GoalStatus;
use qaqh_session::db::goals::{self, GoalRow, GoalUpdate};
use qaqh_subagent::goal::GoalView;

use crate::service::QaqhService;
use crate::service::goal::{goals_config, publish_goal};

fn host_view(row: &GoalRow) -> GoalView {
    GoalView {
        goal_id: row.goal_id.clone(),
        session_id: row.session_id.clone(),
        objective: row.objective.clone(),
        status: row.status,
        token_budget: row.token_budget,
        tokens_used: row.tokens_used,
        time_used_ms: row.time_used_ms,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
    }
}

impl qaqh_subagent::goal::GoalHost for QaqhService {
    fn create_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<u64>,
    ) -> Result<GoalView, String> {
        let config = goals_config();
        if !config.enabled {
            return Err("goals feature is disabled".to_string());
        }
        let objective = objective.trim();
        if objective.is_empty() {
            return Err("objective is required".to_string());
        }
        if let Some(budget) = token_budget {
            if budget == 0 {
                return Err("goal token budget must be positive".to_string());
            }
            if let Some(max) = config.max_token_budget
                && budget > max
            {
                return Err(format!(
                    "goal token budget {budget} exceeds the configured maximum {max}"
                ));
            }
        }

        let budget = token_budget.or(config.max_token_budget);
        let goal_id = crate::generate_ulid();

        let session = self
            .owners()
            .db()
            .read_blocking({
                let session_id = session_id.to_string();
                move |conn| qaqh_session::db::handoff::handoff_chain_root(conn, &session_id)
            })
            .map_err(|error| error.to_string())?;
        let objective = objective.to_string();
        let row = self
            .owners()
            .db()
            .write_blocking(move |conn| {
                goals::create_goal(conn, &session, &goal_id, &objective, budget)
            })
            .map_err(|error| error.to_string())?;
        publish_goal(self, session_id, Some(goals::goal_view(&row)));
        self.root_directory()
            .with_tree(session_id, |registry| {
                registry.continue_goal_if_idle(session_id);
            })
            .map_err(|error| error.to_string())?;
        Ok(host_view(&row))
    }

    fn update_goal_status(&self, session_id: &str, status: GoalStatus) -> Result<GoalView, String> {
        let existing = self
            .owners()
            .db()
            .read_blocking({
                let session_id = session_id.to_string();
                move |conn| goals::resolve_goal(conn, &session_id)
            })
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("session {session_id} has no goal"))?;

        let session = existing.session_id.clone();
        let expected = existing.goal_id.clone();
        let update = GoalUpdate {
            status: Some(status),
            ..Default::default()
        };
        let row = self
            .owners()
            .db()
            .write_blocking(move |conn| {
                goals::update_goal(conn, &session, &update, Some(&expected))
            })
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("session {session_id} goal changed concurrently"))?;
        publish_goal(self, session_id, Some(goals::goal_view(&row)));
        if row.status == GoalStatus::Active {
            self.root_directory()
                .with_tree(session_id, |registry| {
                    registry.continue_goal_if_idle(session_id);
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(host_view(&row))
    }

    fn get_goal(&self, session_id: &str) -> Result<Option<GoalView>, String> {
        let row = self
            .owners()
            .db()
            .read_blocking({
                let session_id = session_id.to_string();
                move |conn| goals::resolve_goal(conn, &session_id)
            })
            .map_err(|error| error.to_string())?;
        Ok(row.as_ref().map(host_view))
    }
}
