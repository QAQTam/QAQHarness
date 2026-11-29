//! Goal 工具面(ADR-0015 切片 D):`create_goal` / `update_goal` / `get_goal`。
//!
//! Codex goal 语义的本仓落地:模型只能声明 complete/blocked/paused,
//! resume 与预算态由用户命令(`goal.set`)或系统控制。宿主(`GoalHost`)由
//! v4.5 P2-1b 起在**注册期显式注入**工具实例(`register(mgr, Arc<dyn
//! GoalHost>)`);进程级 `OnceLock` 槽已物理删除,未注入即无法构造,不做
//! 降级。工具仅注入根会话(registry spawn 侧控制)。
//!
//! 原独立叶子 crate,v4.5 P2-1a 物理并入本 crate(依赖面为 subagent 既有依赖
//! 的子集,无环)。

use std::sync::Arc;

use qaqh_core_vocab::GoalStatus;
use qaqh_tool_core::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// ── 词表 ────────────────────────────────────────────────────────────────────

/// 会话持久目标的读模型(ADR-0015)。`token_budget` 缺席 = 无预算;
/// `tokens_used`/`time_used_ms` 是内核记账的累计消耗,客户端不得自行推算。
///
/// v4.10 P5-1 依赖清零：与 ringing 契约 state 版**同形**的本地定义（字段逐字
/// 一致，`session_id` 保持 String）；`status` 直接取 `qaqh_core_vocab::GoalStatus`
/// （六态同名）。构造与比较逻辑不变；下游实现方随 P5-2 迁移 import 路径。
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

// ── Host ────────────────────────────────────────────────────────────────────

/// 宿主边界:runtime 以 QaqhService 实现(DB 权威 + 事件 + 续跑)。
pub trait GoalHost: Send + Sync {
    /// 创建 goal。已有未完成 goal → Err(模型须先 complete/clear)。
    fn create_goal(
        &self,
        session_id: &str,
        objective: &str,
        token_budget: Option<u64>,
    ) -> Result<GoalView, String>;
    /// 状态迁移(模型面只许 complete/blocked/paused,工具侧已校验)。
    fn update_goal_status(&self, session_id: &str, status: GoalStatus) -> Result<GoalView, String>;
    fn get_goal(&self, session_id: &str) -> Result<Option<GoalView>, String>;
}

// ── Output ──────────────────────────────────────────────────────────────────

/// 三工具共用输出(Codex GoalToolResponse 同构)。
///
/// 不派生 `JsonSchema`：`status` 走 vocab `GoalStatus`（词表未派生 schemars），
/// 且三工具的模型可见输出是 `ToolArtifact::GoalState`——args schema 不受影响。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoalToolOutput {
    pub goal: Option<GoalView>,
    pub remaining_tokens: Option<u64>,
    /// complete 且有用量时的汇报指令;其余场合缺席。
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

// ── Args ────────────────────────────────────────────────────────────────────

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

// ── Tools ───────────────────────────────────────────────────────────────────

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
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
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
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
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
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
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

    /// update_goal 的模型面值域只有三态;resume 等态不在 schema 里。
    #[test]
    fn update_status_schema_is_the_model_vocabulary() {
        let schema = schemars::schema_for!(UpdateGoalStatus);
        let value = serde_json::to_value(&schema).expect("schema json");
        let variants = value["enum"].as_array().expect("string enum");
        let names: Vec<&str> = variants.iter().filter_map(|v| v.as_str()).collect();
        assert_eq!(names, vec!["complete", "blocked", "paused"]);
    }
}
