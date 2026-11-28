//! Task board tools backed by the in-process [`TaskBoardHost`].

use std::time::Duration;

use qaqh_tool_core::ToolRisk;
use qaqh_tool_core::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::host::{
    TaskBoardHost, TaskBoardTask, TaskClaimAction, TaskClaimRequest, TaskCloseAction,
    TaskCloseRequest, TaskCreateRequest, TaskListRequest, TaskUpdateAction, TaskUpdateRequest,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskCreateArgs {
    /// Short task title.
    title: String,
    /// Optional sha256 content id for the full description.
    #[serde(default)]
    description_ref: Option<String>,
    // Advisory write scopes: overlap with in-progress tasks is reported as a
    // warning, never a block.
    /// Advisory workspace-relative file or directory prefixes this task expects to modify.
    #[serde(default)]
    write_scopes: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskClaimArgs {
    task_id: String,
    action: TaskClaimAction,
    /// Required for release.
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskUpdateArgs {
    task_id: String,
    action: TaskUpdateAction,
    /// Task id this task depends on (action=add_dependency).
    #[serde(default)]
    depends_on: Option<String>,
    /// Content id of the artifact to attach (action=attach_artifact).
    #[serde(default)]
    artifact_ref: Option<String>,
    /// Media type of the attached artifact.
    #[serde(default)]
    media_type: Option<String>,
    /// Replacement acceptance criteria (action=set_acceptance).
    #[serde(default)]
    acceptance: Option<Vec<String>>,
    /// Target member (session id) for action=reassign. Root-only.
    #[serde(default)]
    owner: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskCloseArgs {
    task_id: String,
    action: TaskCloseAction,
    /// Content id of the completion result.
    #[serde(default)]
    result_ref: Option<String>,
    /// Close/cancel reason.
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskListArgs {
    /// Filter by state: open | claimed | completed | closed | cancelled.
    #[serde(default)]
    state: Option<String>,
    /// Owner filter (session id or agent path); cannot combine with unowned.
    #[serde(default)]
    owner: Option<String>,
    /// Filter tasks by whether they have no owner; cannot combine with owner.
    #[serde(default)]
    unowned: Option<bool>,
    /// Filter by derived readiness (all dependencies completed/closed).
    #[serde(default)]
    ready: Option<bool>,
    /// Zero-based result offset. Defaults to 0.
    #[serde(default)]
    cursor: Option<u64>,
    /// Number of rows, 1 through 100. Defaults to 50.
    #[serde(default)]
    limit: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskOutput {
    pub task: TaskBoardTask,
}

impl TaskOutput {
    fn summary_text(&self) -> String {
        format!(
            "{} [{}] epoch={}",
            self.task.task_id, self.task.state, self.task.claim_epoch
        )
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaskListOutput {
    pub tasks: Vec<TaskBoardTask>,
    /// Present when more pages remain after this one (cursor offset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
}

impl TaskListOutput {
    pub fn summary_text(&self) -> String {
        format!("{} task(s)", self.tasks.len())
    }
}

/// `task_create`：任务板宿主在注册期注入（v4.5 P2-1b，无全局槽）。
pub struct TaskCreateTool {
    pub host: std::sync::Arc<dyn TaskBoardHost>,
}

impl TaskCreateTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: TaskCreateArgs,
    ) -> Result<TaskOutput, ToolExecutionError> {
        let task = self.host
            .task_create(TaskCreateRequest {
                caller_session_id: &ctx.session_id,
                title: &args.title,
                description_ref: args.description_ref.as_deref(),
                write_scopes: args.write_scopes.as_deref().unwrap_or(&[]),
            })
            .map_err(|error| task_error("task_create_failed", error))?;
        Ok(TaskOutput { task })
    }
}


pub struct TaskClaimTool {
    pub host: std::sync::Arc<dyn TaskBoardHost>,
}

impl TaskClaimTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: TaskClaimArgs,
    ) -> Result<TaskOutput, ToolExecutionError> {
        let task = self.host
            .task_claim(TaskClaimRequest {
                caller_session_id: &ctx.session_id,
                task_id: &args.task_id,
                action: args.action,
                reason: args.reason.as_deref(),
            })
            .map_err(|error| task_error("task_claim_failed", error))?;
        Ok(TaskOutput { task })
    }
}


pub struct TaskUpdateTool {
    pub host: std::sync::Arc<dyn TaskBoardHost>,
}

impl TaskUpdateTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: TaskUpdateArgs,
    ) -> Result<TaskOutput, ToolExecutionError> {
        let task = self.host
            .task_update(TaskUpdateRequest {
                caller_session_id: &ctx.session_id,
                task_id: &args.task_id,
                action: args.action,
                depends_on: args.depends_on.as_deref(),
                artifact_ref: args.artifact_ref.as_deref(),
                media_type: args.media_type.as_deref(),
                acceptance: args.acceptance.as_deref(),
                owner: args.owner.as_deref(),
            })
            .map_err(|error| task_error("task_update_failed", error))?;
        Ok(TaskOutput { task })
    }
}


pub struct TaskCloseTool {
    pub host: std::sync::Arc<dyn TaskBoardHost>,
}

impl TaskCloseTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: TaskCloseArgs,
    ) -> Result<TaskOutput, ToolExecutionError> {
        let task = self.host
            .task_close(TaskCloseRequest {
                caller_session_id: &ctx.session_id,
                task_id: &args.task_id,
                action: args.action,
                result_ref: args.result_ref.as_deref(),
                reason: args.reason.as_deref(),
            })
            .map_err(|error| task_error("task_close_failed", error))?;
        Ok(TaskOutput { task })
    }
}


pub struct TaskListTool {
    pub host: std::sync::Arc<dyn TaskBoardHost>,
}

impl TaskListTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub fn execute(
        &self,
        ctx: &ToolCallContext,
        args: TaskListArgs,
    ) -> Result<TaskListOutput, ToolExecutionError> {
        let page = self.host
            .task_list(TaskListRequest {
                caller_session_id: &ctx.session_id,
                state: args.state.as_deref(),
                owner: args.owner.as_deref(),
                unowned: args.unowned,
                ready: args.ready,
                cursor: args.cursor,
                limit: args.limit,
            })
            .map_err(|error| task_error("task_list_failed", error))?;
        Ok(TaskListOutput {
            tasks: page.tasks,
            next_cursor: page.next_cursor,
        })
    }
}


fn task_error(code: &str, message: impl Into<String>) -> ToolExecutionError {
    let kind = match code {
        "task_create_failed" | "task_claim_failed" | "task_update_failed" | "task_close_failed"
        | "task_list_failed" => ToolErrorKind::Execution,
        _ => ToolErrorKind::Custom,
    };
    let mut error = ToolError::new(kind, message)
        .with_hint("Check the task board state and retry with a valid transition.");
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    ToolExecutionError::Recoverable(error)
}
