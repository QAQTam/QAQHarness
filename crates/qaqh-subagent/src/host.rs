
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub type HostFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterAgentDelivery {
    Queue,
    #[default]
    Trigger,
    Interrupt,
    Steer,
    Interject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedSubagent {
    pub session_id: String,
    pub child_session_id: String,
    pub parent_agent_path: String,
    pub child_agent_path: String,
}

/// Explicit logical status exposed by `list_agents`.
///
/// `Completed` describes the last terminal lifecycle fact, while
/// [`ListedAgentResidency::Unloaded`] only means that no worker is resident.
/// The two values must not be collapsed into a single "closed" state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListedAgentStatus {
    #[default]
    PendingInit,
    Running,
    WaitingUser,
    Interrupted,
    Completed,
    Errored,
    Shutdown,
    NotFound,
}

/// Whether an agent worker is resident in the daemon.
///
/// This is an explicit registry state, not a `SessionManager` or process-table
/// guess. Unloaded agents remain listable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListedAgentResidency {
    Loaded,
    #[default]
    Unloaded,
}

/// 子代理终态摘要（**结果面**）。
///
/// 与 codex `AgentStatus::Completed(Option<String>)` 同构：最终答复属于
/// 状态面，由 `list_agents` 直接返回。此前它被寄存在 `ProcessRegistry` 的
/// `answer` 槽里，逼得 `spawn_subagent` 必须返回一个进程 id、取消多出一条
/// 无校验路径、reload 还会换 id——结果面缺失派生的一串补丁。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentOutcome {
    /// 最终答复正文；取消路径为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    pub exit_code: i32,
}

/// Logical agent metadata returned by `list_agents`.
///
/// This is intentionally independent of runtime handles and session storage:
/// unloaded agents remain listable as long as their canonical graph metadata
/// exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ListedAgent {
    pub root_session_id: String,
    pub agent_id: String,
    pub agent_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub status: ListedAgentStatus,
    pub residency: ListedAgentResidency,
    pub created_at_ms: i64,
    /// 终态摘要；子代理进入终态后出现（`process check` 的替代读法）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentOutcome>,
}

#[derive(Debug, Clone)]
pub struct SpawnSubagentRequest<'a> {
    pub parent_session_id: &'a str,
    pub requested_name: &'a str,
    pub tools: &'a [String],

    pub selection: Option<&'a qaqh_types::ModelSelection>,
    pub workspace: Option<&'a str>,

    pub fork: bool,
}

#[derive(Debug, Clone)]
pub struct SendAgentMessageRequest<'a> {
    pub caller_session_id: &'a str,
    pub target: &'a str,
    pub text: &'a str,
    pub delivery: InterAgentDelivery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentAgentMessage {
    pub message_id: String,
    pub recipient: String,
    pub delivery: InterAgentDelivery,
}

#[derive(Clone)]
pub struct WaitAgentRequest<'a> {
    pub caller_session_id: &'a str,
    pub timeout: Duration,

    pub should_cancel: &'a (dyn Fn() -> bool + Sync),

    pub targets: &'a [String],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitAgentOutcome {

    Settled,

    TimedOut,

    Cancelled,
}

#[derive(Debug, Clone)]
pub struct InterruptAgentRequest<'a> {
    pub caller_session_id: &'a str,
    pub target: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptedAgent {
    pub recipient: String,
    pub previous_status: String,
}

/// Task board task projection exposed to tools and the daemon wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskBoardTask {
    pub task_id: String,
    pub title: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub claim_epoch: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<TaskBoardArtifact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<String>,
    /// advisory 文件触及范围(工作区相对前缀;ADR-0033 切片B,dsh write_scopes 同律)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scopes: Vec<String>,
    /// 未完成任务的全部依赖已达标(open 才可能 ready;派生值,不入库)。
    pub ready: bool,
    /// 与其他进行中(claimed)任务的 write_scopes 前缀相交警告;绝不阻止操作。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scope_warnings: Vec<String>,
    /// Owner 的 session id(与 owner path 双轨;寻址权威见 ADR-0033)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskBoardArtifact {
    pub content_id: String,
    pub media_type: String,
    pub added_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskClaimAction {
    Claim,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskUpdateAction {
    AddDependency,
    AttachArtifact,
    SetAcceptance,
    /// Root-only: assign the task to another member (open/claimed → claimed).
    Reassign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskCloseAction {
    Complete,
    Close,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct TaskCreateRequest<'a> {
    pub caller_session_id: &'a str,
    pub title: &'a str,
    pub description_ref: Option<&'a str>,

    pub write_scopes: &'a [String],
}

#[derive(Debug, Clone)]
pub struct TaskClaimRequest<'a> {
    pub caller_session_id: &'a str,
    pub task_id: &'a str,
    pub action: TaskClaimAction,
    pub reason: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct TaskUpdateRequest<'a> {
    pub caller_session_id: &'a str,
    pub task_id: &'a str,
    pub action: TaskUpdateAction,
    pub depends_on: Option<&'a str>,
    pub artifact_ref: Option<&'a str>,
    pub media_type: Option<&'a str>,
    pub acceptance: Option<&'a [String]>,

    pub owner: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct TaskCloseRequest<'a> {
    pub caller_session_id: &'a str,
    pub task_id: &'a str,
    pub action: TaskCloseAction,
    pub result_ref: Option<&'a str>,
    pub reason: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct TaskListRequest<'a> {
    pub caller_session_id: &'a str,

    pub state: Option<&'a str>,

    pub owner: Option<&'a str>,

    pub unowned: Option<bool>,

    pub ready: Option<bool>,

    pub cursor: Option<u64>,

    pub limit: Option<u64>,
}

pub fn normalize_write_scope(raw: &str) -> Result<String, String> {
    let normalized: String = raw
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string();
    if normalized.is_empty() || normalized == "." {
        return Err(format!("write scope {raw:?} is empty after normalization"));
    }
    if normalized.len() > 256 {
        return Err(format!(
            "write scope {raw:?} exceeds 256 characters after normalization"
        ));
    }
    Ok(normalized)
}

fn scope_overlaps(a: &str, b: &str) -> bool {
    let a = if a.ends_with('/') { a.to_string() } else { format!("{a}/") };
    let b = if b.ends_with('/') { b.to_string() } else { format!("{b}/") };
    a.starts_with(&b) || b.starts_with(&a)
}

pub fn task_is_ready(
    task: &TaskBoardTask,
    all: &std::collections::HashMap<String, &TaskBoardTask>,
) -> bool {
    if task.state != "open" {
        return false;
    }
    task.depends_on.iter().all(|dep| {
        all.get(dep).is_some_and(|dep_task| {
            dep_task.state == "completed" || dep_task.state == "closed"
        })
    })
}

pub fn write_scope_warnings(task: &TaskBoardTask, board: &[&TaskBoardTask]) -> Vec<String> {
    let mut warnings = Vec::new();
    if task.write_scopes.is_empty() {
        return warnings;
    }
    for other in board {
        if other.task_id == task.task_id
            || other.state != "claimed"
            || other.write_scopes.is_empty()
        {
            continue;
        }
        for scope in &task.write_scopes {
            for other_scope in &other.write_scopes {
                if scope_overlaps(scope, other_scope) {
                    let warning =
                        format!("write scope {scope:?} overlaps claimed task {}", other.task_id);
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }
        }
    }
    warnings
}

/// `task_list` 的分页结果(dsh 同律:还有下一页时带 next_cursor)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaskListPage {
    pub tasks: Vec<TaskBoardTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
}

pub trait TaskBoardHost: Send + Sync {
    fn task_create(&self, request: TaskCreateRequest<'_>) -> Result<TaskBoardTask, String>;
    fn task_claim(&self, request: TaskClaimRequest<'_>) -> Result<TaskBoardTask, String>;
    fn task_update(&self, request: TaskUpdateRequest<'_>) -> Result<TaskBoardTask, String>;
    fn task_close(&self, request: TaskCloseRequest<'_>) -> Result<TaskBoardTask, String>;
    fn task_list(&self, request: TaskListRequest<'_>) -> Result<TaskListPage, String>;
}

pub trait SubagentHost: Send + Sync {

    fn spawn_subagent<'a>(
        &'a self,
        request: SpawnSubagentRequest<'a>,
    ) -> HostFuture<'a, Result<SpawnedSubagent, String>>;

    fn list_agents<'a>(
        &'a self,
        caller_session_id: &'a str,
        path_prefix: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>>;

    fn send_agent_message<'a>(
        &'a self,
        request: SendAgentMessageRequest<'a>,
    ) -> HostFuture<'a, Result<SentAgentMessage, String>>;

    fn wait_agent<'a>(
        &'a self,
        request: WaitAgentRequest<'a>,
    ) -> HostFuture<'a, Result<WaitAgentOutcome, String>>;

    fn interrupt_agent<'a>(
        &'a self,
        request: InterruptAgentRequest<'a>,
    ) -> HostFuture<'a, Result<InterruptedAgent, String>>;
}
