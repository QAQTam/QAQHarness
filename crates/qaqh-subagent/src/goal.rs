
use std::sync::Arc;

use qaqh_core_vocab::GoalStatus;
use qaqh_tool_core::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalView {
    pub goal_id: String,
    pub session_id: String,
    pub objective: String,
    pub status: GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    pub tokens_used: u64,
    pub time_used_ms: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub trait GoalHost: Send + Sync {

    fn create_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<u64>,
    ) -> Result<GoalView, String>;

    fn update_goal_status(&self, session_id: &str, status: GoalStatus) -> Result<GoalView, String>;
    fn get_goal(&self, session_id: &str) -> Result<Option<GoalView>, String>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalToolOutput {
    pub goal: Option<GoalView>,
    pub remaining_tokens: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_budget_report: Option<String>,
}

impl GoalToolOutput {
    fn new(goal: Option<GoalView>, report_complete: bool) -> Self {
        let remaining_tokens = goal
            .as_ref()
            .and_then(|g| g.token_budget.map(|b| b.saturating_sub(g.tokens_used)));
        let completion_budget_report = if report_complete
            && goal.as_ref().is_some_and(|g| {
                g.status == GoalStatus::Complete && (g.token_budget.is_some() || g.time_used_ms > 0)
            }) {
            Some(
                "Goal achieved. Report final usage from this tool result's goal fields: \
                 if token_budget is present, include tokens_used/token_budget; \
                 if time_used_ms > 0, summarize elapsed time concisely in the response language."
                    .to_string(),
            )
        } else {
            None
        };
        Self {
            goal,
            remaining_tokens,
            completion_budget_report,
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct CreateGoalArgs {
    /// Required. The concrete objective to start pursuing.
    pub objective: String,
    /// Positive token budget. Omit unless explicitly requested.
    #[serde(default)]
    pub token_budget: Option<u64>,
}

/// 模型面只许三态;resume/budget/usage 态由用户或系统控制。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateGoalStatus {
    Complete,
    Blocked,
    Paused,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct UpdateGoalArgs {
    pub status: UpdateGoalStatus,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct GetGoalArgs {}

pub struct CreateGoalTool {
    pub host: Arc<dyn GoalHost>,
}
pub struct UpdateGoalTool {
    pub host: Arc<dyn GoalHost>,
}
pub struct GetGoalTool {
    pub host: Arc<dyn GoalHost>,
}

fn goal_error(
    code: &str,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> ToolExecutionError {
    let kind = match code {
        "missing_objective" | "invalid_status" => ToolErrorKind::InvalidArguments,
        _ => ToolErrorKind::Execution,
    };
    let mut error = ToolError::new(kind, message).with_hint(hint);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    ToolExecutionError::Recoverable(error)
}

impl CreateGoalTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: CreateGoalArgs,
    ) -> Result<GoalToolOutput, ToolExecutionError> {
        let objective = args.objective.trim().to_string();
        if objective.is_empty() {
            return Err(goal_error(
                "missing_objective",
                "create_goal: objective is required",
                "Provide the concrete objective to pursue.",
            ));
        }
        let goal = self
            .host
            .create_goal(&ctx.session_id, &objective, args.token_budget)
            .map_err(|error| {
                goal_error(
                    "goal_create_failed",
                    format!("create_goal: {error}"),
                    "Complete or clear the existing goal first (update_goal / goal.clear).",
                )
            })?;
        Ok(GoalToolOutput::new(Some(goal), false))
    }
}

impl UpdateGoalTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: UpdateGoalArgs,
    ) -> Result<GoalToolOutput, ToolExecutionError> {
        let status = match args.status {
            UpdateGoalStatus::Complete => GoalStatus::Complete,
            UpdateGoalStatus::Blocked => GoalStatus::Blocked,
            UpdateGoalStatus::Paused => GoalStatus::Paused,
        };
        let goal = self
            .host
            .update_goal_status(&ctx.session_id, status)
            .map_err(|error| {
                goal_error(
                    "goal_update_failed",
                    format!("update_goal: {error}"),
                    "Check get_goal for the current goal state.",
                )
            })?;
        Ok(GoalToolOutput::new(
            Some(goal),
            args.status == UpdateGoalStatus::Complete,
        ))
    }
}

impl GetGoalTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        _args: GetGoalArgs,
    ) -> Result<GoalToolOutput, ToolExecutionError> {
        let goal = self.host.get_goal(&ctx.session_id).map_err(|error| {
            goal_error(
                "goal_read_failed",
                format!("get_goal: {error}"),
                "Check daemon logs.",
            )
        })?;
        Ok(GoalToolOutput::new(goal, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubGoalHost;
    impl GoalHost for StubGoalHost {
        fn create_goal(
            &self,
            _session_id: &str,
            _objective: &str,
            _token_budget: Option<u64>,
        ) -> Result<GoalView, String> {
            Err("stub".to_string())
        }
        fn update_goal_status(
            &self,
            _session_id: &str,
            _status: GoalStatus,
        ) -> Result<GoalView, String> {
            Err("stub".to_string())
        }
        fn get_goal(&self, _session_id: &str) -> Result<Option<GoalView>, String> {
            Ok(None)
        }
    }

    #[test]
    fn update_status_schema_is_the_model_vocabulary() {
        let schema = schemars::schema_for!(UpdateGoalStatus);
        let value = serde_json::to_value(&schema).expect("schema json");
        let variants = value["enum"].as_array().expect("string enum");
        let names: Vec<&str> = variants.iter().filter_map(|v| v.as_str()).collect();
        assert_eq!(names, vec!["complete", "blocked", "paused"]);
    }
}
