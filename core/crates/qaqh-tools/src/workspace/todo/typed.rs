
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::workspace::tool_api::{ToolError, ToolErrorKind, ToolExecutionError};

use std::sync::Arc;

use super::host::TodoHost;
use super::model::{TodoItem, TodoStatus};
use super::parse::{format_todo_id, parse_todo_text, render_todo_with_ids};
use super::store::{count_status, normalize_current_id, status_name};

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]

pub struct TodoListArgs {
    /// pending | in_progress | completed | cancelled.
    #[serde(default)]
    pub status: Option<TodoStatusArg>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct TodoCounts {
    pub pending: usize,
    pub in_progress: usize,
    pub completed: usize,
    pub cancelled: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename_all = "snake_case")]
/// 模型入参状态词（`TodoStatusView` 更名，D1-1 §3.1）：仅供 `TodoUpdateArgs`
/// 等模型入参宽容解析（`complete`/`canceled` 别名 + JsonSchema）；输出面
/// 一律持有 core-vocab 权威 [`qaqh_protocol::TodoStatus`]，严禁把
/// `schemars`/`serde(alias)` 污染进 `qaqh-core-vocab`。
pub enum TodoStatusArg {

    Pending,
    InProgress,
    #[serde(alias = "complete")]
    Completed,
    #[serde(alias = "canceled")]
    Cancelled,
}

impl From<&TodoStatus> for TodoStatusArg {
    fn from(status: &TodoStatus) -> Self {
        match status {
            TodoStatus::Pending => Self::Pending,
            TodoStatus::InProgress => Self::InProgress,
            TodoStatus::Completed => Self::Completed,
            TodoStatus::Cancelled => Self::Cancelled,
        }
    }
}

impl From<TodoStatusArg> for TodoStatus {
    fn from(view: TodoStatusArg) -> Self {
        match view {
            TodoStatusArg::Pending => Self::Pending,
            TodoStatusArg::InProgress => Self::InProgress,
            TodoStatusArg::Completed => Self::Completed,
            TodoStatusArg::Cancelled => Self::Cancelled,
        }
    }
}

impl From<&TodoStatus> for qaqh_protocol::TodoStatus {
    fn from(status: &TodoStatus) -> Self {
        match status {
            TodoStatus::Pending => Self::Pending,
            TodoStatus::InProgress => Self::InProgress,
            TodoStatus::Completed => Self::Completed,
            TodoStatus::Cancelled => Self::Cancelled,
        }
    }
}

pub use qaqh_protocol::TodoItemView;

impl From<&TodoItem> for TodoItemView {
    fn from(item: &TodoItem) -> Self {
        Self {
            id: item.id.clone(),
            title: item.title.clone(),
            description: item.description.clone(),
            status: qaqh_protocol::TodoStatus::from(&item.status),
            evidence: item.evidence.clone(),
            owner: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]

pub struct TodoWriteArgs {
    /// The full todo list, plain text. Empty string clears the list.
    pub list: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]

pub struct TodoUpdateArgs {
    /// Item id (1-99; e.g. 1 for 01).
    #[schemars(range(min = 1, max = 99))]
    pub id: u8,
    /// pending | in_progress | completed | cancelled.
    pub status: TodoStatusArg,
    /// Required when completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoListOutput {
    pub items: Vec<TodoItemView>,
    pub current_id: Option<String>,
    pub counts: TodoCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoWriteOutput {
    pub total: usize,
    pub in_progress: usize,
    pub message: String,

    #[serde(default)]
    pub items: Vec<TodoItemView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoUpdateOutput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<TodoItemView>,
    pub message: String,

    #[serde(default)]
    pub items: Vec<TodoItemView>,
}

impl TodoListOutput {

    pub fn to_snapshot_value(&self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|error| format!("todo.list: {error}"))
    }

    pub fn to_envelope_value(&self) -> Result<Value, String> {
        envelope_value(self, "todo.list")
    }

    pub fn to_envelope_string(&self) -> Result<String, String> {
        serde_json::to_string(&self.to_envelope_value()?)
            .map_err(|error| format!("todo.list: {error}"))
    }
}

impl TodoUpdateOutput {
    pub fn to_envelope_value(&self) -> Result<Value, String> {
        envelope_value(self, "todo.update")
    }
}

fn envelope_value<T: Serialize>(output: &T, label: &str) -> Result<Value, String> {
    let mut value = serde_json::to_value(output).map_err(|error| format!("{label}: {error}"))?;
    if let Some(object) = value.as_object_mut() {
        object.insert("timeis".into(), Value::String(crate::workspace::now_utc8()));
        object.insert("status".into(), Value::String("ok".into()));
    }
    Ok(value)
}

pub fn todo_list_for_typed(
    host: &dyn TodoHost,
    session_id: &str,
    args: &Value,
) -> Result<TodoListOutput, String> {
    let args: TodoListArgs = serde_json::from_value(args.clone()).map_err(|error| {
        crate::workspace::json_err_string(
            "invalid_input",
            format!("invalid todo_list args: {error}"),
            "Use {\"status\": \"pending|in_progress|completed|cancelled\"} or omit it.",
        )
    })?;
    if session_id.is_empty() {
        return Err("no active session".into());
    }
    let store = host
        .load_todo(session_id)?
        .unwrap_or_else(super::host::empty_store);

    let filter = args.status;
    let items: Vec<TodoItemView> = store
        .items
        .iter()
        .filter(|item| {
            filter
                .as_ref()
                .is_none_or(|status| TodoStatusArg::from(&item.status) == *status)
        })
        .map(TodoItemView::from)
        .collect();
    let counts = TodoCounts {
        pending: count_status(&store, TodoStatus::Pending),
        in_progress: count_status(&store, TodoStatus::InProgress),
        completed: count_status(&store, TodoStatus::Completed),
        cancelled: count_status(&store, TodoStatus::Cancelled),
        total: store.items.len(),
    };
    Ok(TodoListOutput {
        items,
        current_id: store.current_id,
        counts,
    })
}

pub fn todo_write_for_typed(
    host: &dyn TodoHost,
    session_id: &str,
    args: &Value,
) -> Result<TodoWriteOutput, String> {
    let args: TodoWriteArgs = serde_json::from_value(args.clone()).map_err(|error| {
        crate::workspace::json_err_string(
            "invalid_input",
            format!("invalid todo_write args: {error}"),
            "Provide the full list as plain text in `list`.",
        )
    })?;
    if session_id.is_empty() {
        return Err("no active session".into());
    }

    let value = host.mutate_todo(
        session_id,
        Box::new(move |store| {
            let replaced = store.items.len();
            store.items = parse_todo_text(&args.list)?;

            store.archived = false;
            store.cleared_notified = false;
            super::store::refresh_archive_flag(store);
            normalize_current_id(store);

            let in_progress = count_status(store, TodoStatus::InProgress);
            let rebuild_note = if replaced > 0 {
                format!(" Replaced {replaced} previous item(s).")
            } else {
                String::new()
            };
            let output = TodoWriteOutput {
                total: store.items.len(),
                in_progress,
                message: format!(
                    "Plan updated: {} item(s), {} in progress.{rebuild_note}",
                    store.items.len(),
                    in_progress
                ),
                items: store.items.iter().map(TodoItemView::from).collect(),
            };
            serde_json::to_value(&output).map_err(|error| format!("todo_write: {error}"))
        }),
    )?;
    serde_json::from_value(value).map_err(|error| format!("todo_write: {error}"))
}

pub fn todo_update_for_typed(
    host: &dyn TodoHost,
    session_id: &str,
    args: &Value,
) -> Result<TodoUpdateOutput, String> {
    let args: TodoUpdateArgs = serde_json::from_value(args.clone()).map_err(|error| {
        crate::workspace::json_err_string(
            "invalid_input",
            format!("invalid todo_update args: {error}"),
            "Use {\"id\": 1..99, \"status\", \"evidence?\"}.",
        )
    })?;

    if !(1..=99).contains(&args.id) {
        return Err(crate::workspace::json_err_string(
            "invalid_input",
            format!("todo id {} out of range", args.id),
            "Item id must be between 1 and 99 (01-99).",
        ));
    }
    let target_id = format_todo_id(args.id);
    if session_id.is_empty() {
        return Err("no active session".into());
    }
    let value = host.mutate_todo(
        session_id,
        Box::new(move |store| {
            let Some(index) = store.items.iter().position(|item| item.id == target_id) else {
                let available = render_todo_with_ids(store);
                return Err(crate::workspace::json_err_string(
                    "not_found",
                    format!("no todo with id `{target_id}`"),
                    format!("Current list:\n{available}"),
                ));
            };
            store.items[index].status = TodoStatus::from(args.status);
            if let Some(evidence) = args
                .evidence
                .as_deref()
                .map(str::trim)
                .filter(|evidence| !evidence.is_empty())
            {
                store.items[index].evidence = Some(evidence.to_string());
            }
            normalize_current_id(store);
            super::store::refresh_archive_flag(store);

            let status_name = status_name(&store.items[index].status);
            let output = TodoUpdateOutput {
                item: Some(TodoItemView::from(&store.items[index])),
                message: format!("Todo `{target_id}` is now {status_name}."),
                items: store.items.iter().map(TodoItemView::from).collect(),
            };
            serde_json::to_value(&output).map_err(|error| format!("todo_update: {error}"))
        }),
    )?;
    serde_json::from_value(value).map_err(|error| format!("todo_update: {error}"))
}

pub fn todo_list_snapshot_value(
    host: &dyn TodoHost,
    session_id: &str,
    status: Option<&str>,
) -> Result<Value, String> {

    let args = match status {
        None => serde_json::json!({}),
        Some(status) => serde_json::json!({ "status": status }),
    };
    todo_list_for_typed(host, session_id, &args)?.to_snapshot_value()
}

pub fn todo_list_value_for(host: &dyn TodoHost, session_id: &str, args: &Value) -> Result<Value, String> {

    let mut tool_args = args.clone();
    if let Some(object) = tool_args.as_object_mut() {
        object.remove("session_id");
    }
    todo_list_for_typed(host, session_id, &tool_args)?.to_envelope_value()
}

fn recoverable(error: String) -> ToolExecutionError {
    ToolExecutionError::Recoverable(legacy_error_to_tool_error(error))
}

fn legacy_error_to_tool_error(raw: String) -> ToolError {
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let code = parsed
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("tool_error");
    let message = parsed
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(&raw)
        .to_string();
    let hint = parsed
        .get("hint")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let kind = match code {
        "invalid_input" | "invalid_args" | "invalid_arguments" => ToolErrorKind::InvalidArguments,
        "not_found" => ToolErrorKind::NotFound,
        "permission_denied" | "permission_required" | "blocked_by_mode" => {
            ToolErrorKind::PermissionDenied
        }
        "cancelled" => ToolErrorKind::Cancelled,
        "timeout" => ToolErrorKind::Timeout,
        _ => ToolErrorKind::Execution,
    };
    let mut error = ToolError::new(kind, message);
    if let Some(hint) = hint {
        error = error.with_hint(hint);
    }
    error
}

#[allow(clippy::result_large_err)]
fn to_args_value<T: Serialize>(args: &T) -> Result<Value, ToolExecutionError> {
    serde_json::to_value(args).map_err(|error| {
        ToolExecutionError::Recoverable(ToolError::invalid_arguments(format!(
            "serialize typed args: {error}"
        )))
    })
}

pub struct TodoWriteTool {
    pub host: Arc<dyn TodoHost>,
}

impl TodoWriteTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &crate::workspace::tool_api::ToolCallContext,
        args: TodoWriteArgs,
    ) -> Result<TodoWriteOutput, ToolExecutionError> {
        let args = to_args_value(&args)?;
        todo_write_for_typed(&*self.host, &ctx.session_id, &args).map_err(recoverable)
    }
}

pub struct TodoUpdateTool {
    pub host: Arc<dyn TodoHost>,
}

impl TodoUpdateTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        ctx: &crate::workspace::tool_api::ToolCallContext,
        args: TodoUpdateArgs,
    ) -> Result<TodoUpdateOutput, ToolExecutionError> {
        let args = to_args_value(&args)?;
        todo_update_for_typed(&*self.host, &ctx.session_id, &args).map_err(recoverable)
    }
}
