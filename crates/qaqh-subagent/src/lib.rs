//! qaqh-subagent — 模型可控的新对话（子代理）工具面。
//!
//! ADR-0014：子代理**就是会话**——与普通会话同一条装配路径，血缘
//! （`parent_session_id`）、工具白名单与 Subagent sandbox 角色由会话行承载。
//!
//! 1. `spawn_subagent` 经进程内 [`SubagentHost`] 创建子会话并立即返回；
//!    任务以普通 inter-agent `ConversationSendMessage` 投递。
//! 2. 子 loop 回合终态经 registry 的终态路由回传 canonical 结果消息到父
//!    会话持久 mailbox（父 idle 开新回合、忙则回合边界合流）。没有
//!    collector 线程，没有重试循环。
//! 3. ADR-0018：子代理=会话，生命周期预算与父同律（上下文压力 → handoff）。
//!    独立的 120s 墙钟超时清扫已退役；模型选择继承父会话行，工具面与父
//!    会话同律（STANDARD），不再有配置面白名单/超时旋钮。
//!
//! ## Registration
//!
//! ADR-0014 切片 D：最小工具集（spawn_subagent / send_message / wait_agent /
//! list_agents / interrupt_agent）经 `SpawnInput.tool_registrars` 进入每个
//! 会话。切片 E：协作工具面（task_*/board_*，`register_collaboration_tools`）
//! 同路进入每个会话——任务板按根树键控，lead 建任务、子级认领干活。

#![cfg_attr(not(test), forbid(unsafe_code))]
#![allow(clippy::result_large_err)] // TypedTool's frozen public error boundary.

use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::tool_api::{ToolCallContext, ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod host;
pub mod goal;
mod task_tools;
pub mod v2;
#[cfg(test)]
mod host_isolation_tests;
pub use host::{
    AgentOutcome, HostFuture, InterAgentDelivery, InterruptAgentRequest, InterruptedAgent,
    ListedAgent, ListedAgentResidency, ListedAgentStatus, SendAgentMessageRequest,
    SentAgentMessage, SpawnSubagentRequest, SpawnedSubagent, SubagentHost, TaskBoardArtifact,
    TaskBoardHost, TaskBoardTask, TaskClaimAction, TaskClaimRequest, TaskCloseAction,
    TaskCloseRequest, TaskCreateRequest, TaskListPage, TaskListRequest, TaskUpdateAction,
    TaskUpdateRequest, WaitAgentOutcome, WaitAgentRequest, normalize_write_scope,
    task_is_ready, write_scope_warnings,
};

/// 子代理固定身份提示：注入到子代理任务文本的 `[SYSTEM]` 段。
/// 子代理的 base system prompt（`backend_prompt.md`）与主代理同源（同 config
/// 加载），前缀天然一致、可命中 provider 前缀缓存；本段补充子代理专属身份约束。
const SUBAGENT_IDENTITY_PROMPT: &str = "\
You are a subagent engineer working in QAQ-Harness. Follow the main coding agent's \
instructions exactly, never take unauthorized actions, and complete the assigned task faithfully.";

const WAIT_AGENT_MIN_TIMEOUT_MS: u64 = 1_000;
const WAIT_AGENT_DEFAULT_TIMEOUT_MS: u64 = 30_000;
const WAIT_AGENT_MAX_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnSubagentArgs {
    /// Short description of the task for the subagent.
    task_description: String,
    /// Name for this subagent, verb+task phrase (e.g. 'explore_task', 'review_code').
    #[serde(default)]
    agent_name: Option<String>,
    /// Optional background context to hand to the subagent before the task.
    #[serde(default)]
    context: Option<String>,
    /// Context inheritance: fresh (default) = child does not see this
    /// conversation; fork = the parent's completed turns are seeded into the
    /// child's log (the current in-flight turn is not included).
    #[serde(default)]
    mode: Option<SpawnMode>,
}

/// Subagent context inheritance mode folded into the single `mode` parameter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpawnMode {
    #[default]
    Fresh,
    Fork,
}

/// Model-visible JSON is always exactly `{session_id, name, content}`: the
/// session id is the only teammate address. `task_text` stays an internal
/// effect.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct SpawnSubagentOutput {
    session_id: String,
    name: String,
    content: String,
    #[serde(skip)]
    #[schemars(skip)]
    task_text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListAgentsArgs {
    /// Absolute or caller-relative AgentPath prefix. Defaults to /root.
    #[serde(default)]
    path_prefix: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ListAgentsOutput {
    agents: Vec<ListedAgent>,
}

impl ListAgentsOutput {
    fn summary_text(&self) -> String {
        format!("{} agent(s)", self.agents.len())
    }
}

pub struct ListAgentsTool {
    pub host: Arc<dyn SubagentHost>,
}

impl ListAgentsTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: ListAgentsArgs,
    ) -> Result<ListAgentsOutput, ToolExecutionError> {
        let path_prefix = args
            .path_prefix
            .as_deref()
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
            .unwrap_or("/root");
        let host = self.host.as_ref();
        let agents = host
            .list_agents(&ctx.session_id, path_prefix)
            .await
            .map_err(|error| {
                subagent_error(
                    "list_error",
                    format!("list_agents: {error}"),
                    "Check that the path prefix names a valid AgentPath in the current root tree.",
                )
            })?;
        Ok(ListAgentsOutput { agents })
    }
}


#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentMessageArgs {
    /// Recipient: AgentPath (absolute or caller-relative) or a session id
    /// (cross-session chat).
    to: String,
    /// Message body to deliver to the recipient.
    message: String,
    /// Delivery mode: trigger (default, start a turn when the recipient is
    /// idle), queue (wait for the next turn boundary without waking an idle
    /// recipient), steer / interject (merge into the running turn at the
    /// next safe point).
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct AgentMessageOutput {
    message_id: String,
    recipient: String,
    delivery: String,
}

impl AgentMessageOutput {
    fn summary_text(&self) -> String {
        match self.delivery.as_str() {
            "queue" => format!("message queued to {}", self.recipient),
            "trigger" => format!("task triggered at {}", self.recipient),
            "interrupt" => format!("interrupt requested for {}", self.recipient),
            other => format!("{other} message for {}", self.recipient),
        }
    }
}

pub struct SendMessageTool {
    pub host: Arc<dyn SubagentHost>,
}

impl SendMessageTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: AgentMessageArgs,
    ) -> Result<AgentMessageOutput, ToolExecutionError> {
        let delivery = match args.mode.as_deref().map(str::trim) {
            // 默认 trigger:协作原语「让队友行动」的语义是立刻生效;默认
            // queue 会把空闲队友的消息沉睡在队列里,必须再发一条触发消息
            // 才醒(2026-11-29 排查结论)。显式 queue 保留「不唤醒」语义。
            None | Some("") | Some("trigger") => InterAgentDelivery::Trigger,
            Some("queue") => InterAgentDelivery::Queue,
            Some("steer") => InterAgentDelivery::Steer,
            Some("interject") => InterAgentDelivery::Interject,
            Some(other) => {
                return Err(subagent_error(
                    "invalid_mode",
                    format!("send_message: unknown mode {other:?}"),
                    "Use queue, trigger, steer or interject.",
                ));
            }
        };
        handle_agent_message(&*self.host, ctx, args, delivery).await
    }
}


#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitAgentArgs {
    /// Timeout in milliseconds. Defaults to 30000.
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// Session ids (primary) or paths to wait on. Required — the call returns
    /// each target's status and terminal outcome once every target finished.
    targets: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WaitAgentOutput {
    message: String,
    timed_out: bool,
    /// `targets` 模式：目标 agent 的当前状态与终态摘要（结果面）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    agents: Vec<WaitAgentTarget>,
}

/// `wait_agent(targets=...)` 的单个目标快照。
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WaitAgentTarget {
    pub agent_path: String,
    pub status: ListedAgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentOutcome>,
}

pub struct WaitAgentTool {
    pub host: Arc<dyn SubagentHost>,
}

impl WaitAgentTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: WaitAgentArgs,
    ) -> Result<WaitAgentOutput, ToolExecutionError> {
        let timeout_ms = args.timeout_ms.unwrap_or(WAIT_AGENT_DEFAULT_TIMEOUT_MS);
        if !(WAIT_AGENT_MIN_TIMEOUT_MS..=WAIT_AGENT_MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(subagent_error(
                "invalid_timeout",
                format!(
                    "wait_agent timeout_ms must be between {WAIT_AGENT_MIN_TIMEOUT_MS} and \
                     {WAIT_AGENT_MAX_TIMEOUT_MS}"
                ),
                "Use a bounded wait timeout.",
            ));
        }
        let host = self.host.as_ref();
        let should_cancel = || ctx.cancellation.is_cancelled();
        let targets = args.targets;
        if targets.is_empty() {
            // ADR-0033：wait 单语义——只等目标终态；mailbox 水位模式随 50ms
            // 内存轮询一起退役，消息到达靠回合边界合流，无需模型显式等待。
            return Err(subagent_error(
                "missing_targets",
                "wait_agent: at least one target session id is required",
                "Pass the session ids returned by spawn_subagent or list_agents.",
            ));
        }
        match host
            .wait_agent(WaitAgentRequest {
                caller_session_id: &ctx.session_id,
                timeout: Duration::from_millis(timeout_ms),
                should_cancel: &should_cancel,
                targets: &targets,
            })
            .await
            .map_err(|error| {
                subagent_error(
                    "wait_rejected",
                    format!("wait_agent rejected: {error}"),
                    "Check that the caller has a committed canonical mailbox.",
                )
            })? {
            WaitAgentOutcome::Settled => {
                let agents = wait_agent_snapshot(host, &ctx.session_id, &targets).await;
                Ok(WaitAgentOutput {
                    message: format!("Wait completed: {} target(s) finished.", agents.len()),
                    timed_out: false,
                    agents,
                })
            }
            WaitAgentOutcome::TimedOut => {
                let agents = wait_agent_snapshot(host, &ctx.session_id, &targets).await;
                Ok(WaitAgentOutput {
                    message: "Wait timed out.".to_string(),
                    timed_out: true,
                    agents,
                })
            }
            WaitAgentOutcome::Cancelled => Err(subagent_error(
                "wait_cancelled",
                "wait_agent was cancelled",
                "The surrounding turn was cancelled.",
            )),
        }
    }
}


/// 在调用方所属命名空间根（`/root` 或 `/morpheus`）列出代理；读失败退化为空切片。
async fn list_agents_in_caller_namespace(
    host: &dyn SubagentHost,
    caller_session_id: &str,
) -> Vec<ListedAgent> {
    let listed = host.list_agents(caller_session_id, "/root").await;
    match listed {
        Ok(listed) => listed,
        Err(_) => host
            .list_agents(caller_session_id, "/morpheus")
            .await
            .unwrap_or_default(),
    }
}

/// `targets` 模式的快照：一次 `list_agents` 读，读失败退化为空快照。
async fn wait_agent_snapshot(
    host: &dyn SubagentHost,
    caller_session_id: &str,
    targets: &[String],
) -> Vec<WaitAgentTarget> {
    if targets.is_empty() {
        return Vec::new();
    }
    let listed = list_agents_in_caller_namespace(host, caller_session_id).await;
    wait_targets_from_listing(&listed, targets)
}

/// 把 `targets` 解析成状态快照（目标可以是 agent_path 或 agent_id）。
fn wait_targets_from_listing(listed: &[ListedAgent], targets: &[String]) -> Vec<WaitAgentTarget> {
    if targets.is_empty() {
        return Vec::new();
    }
    targets
        .iter()
        .filter_map(|target| {
            listed
                .iter()
                .find(|agent| agent.agent_path == *target || agent.agent_id == *target)
                .map(|agent| WaitAgentTarget {
                    agent_path: agent.agent_path.clone(),
                    status: agent.status,
                    outcome: agent.outcome.clone(),
                })
        })
        .collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InterruptAgentArgs {
    /// Session id (primary, from spawn_subagent/list_agents) or AgentPath.
    target: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct InterruptAgentOutput {
    recipient: String,
    previous_status: String,
}

impl InterruptAgentOutput {
    fn summary_text(&self) -> String {
        format!(
            "interrupt requested for {} (was {})",
            self.recipient, self.previous_status
        )
    }
}

pub struct InterruptAgentTool {
    pub host: Arc<dyn SubagentHost>,
}

impl InterruptAgentTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: InterruptAgentArgs,
    ) -> Result<InterruptAgentOutput, ToolExecutionError> {
        if args.target.trim().is_empty() {
            return Err(subagent_error(
                "missing_target",
                "interrupt_agent target is required",
                "Provide the target session id (from spawn_subagent/list_agents) or an AgentPath.",
            ));
        }
        let host = self.host.as_ref();
        let interrupted = host
            .interrupt_agent(InterruptAgentRequest {
                caller_session_id: &ctx.session_id,
                target: args.target.trim(),
            })
            .await
            .map_err(|error| {
                subagent_error(
                    "interrupt_rejected",
                    format!("interrupt_agent rejected: {error}"),
                    "Root and self interrupts are forbidden; check the target path.",
                )
            })?;
        Ok(InterruptAgentOutput {
            recipient: interrupted.recipient,
            previous_status: interrupted.previous_status,
        })
    }
}


async fn handle_agent_message(
    host: &dyn SubagentHost,
    ctx: &ToolCallContext,
    args: AgentMessageArgs,
    delivery: InterAgentDelivery,
) -> Result<AgentMessageOutput, ToolExecutionError> {
    if args.to.trim().is_empty() {
        return Err(subagent_error(
            "missing_target",
            "agent message target is required",
            "Provide the target session id (from spawn_subagent/list_agents) or an AgentPath.",
        ));
    }
    if args.message.trim().is_empty() {
        return Err(subagent_error(
            "missing_message",
            "agent message body is required",
            "Provide a non-empty message.",
        ));
    }
    let sent = host
        .send_agent_message(SendAgentMessageRequest {
            caller_session_id: &ctx.session_id,
            target: args.to.trim(),
            text: &args.message,
            delivery,
        })
        .await
        .map_err(|error| {
            subagent_error(
                "send_rejected",
                format!("agent message rejected: {error}"),
                "Check the recipient path, root ownership and message size.",
            )
        })?;
    Ok(AgentMessageOutput {
        message_id: sent.message_id,
        recipient: sent.recipient,
        delivery: match sent.delivery {
            InterAgentDelivery::Queue => "queue",
            InterAgentDelivery::Trigger => "trigger",
            InterAgentDelivery::Interrupt => "interrupt",
            InterAgentDelivery::Steer => "steer",
            InterAgentDelivery::Interject => "interject",
        }
        .to_string(),
    })
}

pub struct SpawnSubagentTool {
    pub host: Arc<dyn SubagentHost>,
}

impl SpawnSubagentTool {
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 执行面（v2 桥 [`crate::v2`] 复用）。
    #[allow(clippy::result_large_err)] // ToolExecutionError 是冻结的公共边界
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: SpawnSubagentArgs,
    ) -> Result<SpawnSubagentOutput, ToolExecutionError> {
        handle_spawn_subagent(&*self.host, ctx, args).await
    }
}


/// 构造子代理任务文本：固定身份提示（`[SYSTEM]`）+ 显式包裹的上下文
/// （`<main_subagent_message>`，防止子代理把传入内容当作自己的 user 消息
/// 而直接动项目）+ 任务（`[TASK]`）。
/// 上下文可见性措辞由 fork 派生（dsh inheritsParentContext 同口径）：
/// fresh 不见父对话；fork 继承已完成回合、不见父级在飞回合。
fn build_subagent_task(task_description: &str, context: &str, fork: bool) -> String {
    let visibility = if fork {
        "You are a forked subagent: the parent's completed turns are seeded into your context; you do not see the parent's current in-flight turn."
    } else {
        "You are a fresh subagent: you do not see the parent conversation."
    };
    let mut parts = vec![format!(
        "[SYSTEM]\n{SUBAGENT_IDENTITY_PROMPT}\n{visibility}"
    )];
    if !context.trim().is_empty() {
        parts.push(format!(
            "[CONTEXT]\n<main_subagent_message>\n{}\n</main_subagent_message>",
            context.trim()
        ));
    }
    parts.push(format!("[TASK]\n{}", task_description.trim()));
    parts.join("\n\n")
}

/// 省略 `agent_name` 时的默认名:在调用方的既有子代理中取第一个空闲序号。
/// 花名册读失败退回裸 `sub`(spawn 侧对重名 Fail-Closed,不吞错)。
async fn first_free_default_name(host: &dyn SubagentHost, ctx: &ToolCallContext) -> String {
    let listed = list_agents_in_caller_namespace(host, &ctx.session_id).await;
    let caller_path = listed
        .iter()
        .find(|agent| agent.agent_id == ctx.session_id)
        .map(|agent| agent.agent_path.clone());
    let taken: std::collections::HashSet<String> = listed
        .iter()
        .filter(|agent| {
            caller_path
                .as_ref()
                .is_none_or(|parent| agent.parent_agent_path.as_ref() == Some(parent))
        })
        .filter_map(|agent| agent.agent_path.rsplit('/').next().map(str::to_string))
        .collect();
    std::iter::once("sub".to_string())
        .chain((2..).map(|suffix| format!("sub_{suffix}")))
        .find(|candidate| !taken.contains(candidate))
        .expect("candidate space is unbounded")
}

async fn handle_spawn_subagent(
    host: &dyn SubagentHost,
    ctx: &ToolCallContext,
    args: SpawnSubagentArgs,
) -> Result<SpawnSubagentOutput, ToolExecutionError> {
    let name = match args
        .agent_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(explicit) => explicit.to_string(),
        // 省略名字:在既有兄弟代理里取第一个空闲默认名(sub / sub_2 / …;
        // validate_agent_name 只收 [a-z0-9_],后缀用下划线),连续无名的
        // spawn 不再撞同一路径。显式传入的名字不去重——显式重名就是错误
        // (spawn 侧 Fail-Closed 拒绝,见 registry/spawn.rs)。
        None => first_free_default_name(host, ctx).await,
    };
    validate_agent_name(&name)?;
    let task = args.task_description;
    let context = args.context.unwrap_or_default();
    let fork = args.mode.unwrap_or_default() == SpawnMode::Fork;

    // ADR-0018：子代理=会话——工具面与父会话同律（空白名单 = STANDARD，
    // 装配时从有效 config 解析），模型选择继承父会话行，生命周期预算与父
    // 同律。不再有配置面白名单/超时旋钮，也不在工具路径读全局 config。
    let tools: Vec<String> = Vec::new();

    if task.trim().is_empty() {
        return Err(subagent_error(
            "missing_task",
            "spawn_subagent: task_description is required",
            "Provide a task description.",
        ));
    }
    let task_text = build_subagent_task(&task, &context, fork);

    // 子代理继承主代理的工作区。workspace 由显式 ToolCallContext 注入，
    // 派生工具线程不再读取线程局部状态。为空/`.` 时不传。
    let parent_workspace = ctx.workspace_root.to_string_lossy();
    let workspace = if parent_workspace.is_empty() || parent_workspace == "." {
        None
    } else {
        Some(parent_workspace.into_owned())
    };
    // ── 1. Create the child conversation (ADR-0014: subagent = session). ──
    let spawned = host
        .spawn_subagent(SpawnSubagentRequest {
            parent_session_id: &ctx.session_id,
            requested_name: &name,
            tools: &tools,
            selection: None,
            workspace: workspace.as_deref(),
            fork,
        })
        .await
        .map_err(|error| {
            subagent_error(
                "spawn_error",
                format!("spawn_subagent: host rejected spawn: {error}"),
                "Check that the daemon can start subagent actors.",
            )
        })?;
    if spawned.session_id.is_empty() {
        return Err(subagent_error(
            "spawn_error",
            "spawn_subagent: host returned empty seed",
            "Check host/daemon logs.",
        ));
    }
    // ADR-0033：seed 与 child 是同一个 UUID（历史双 ID 收编）——模型面只暴露
    // 子会话 id 一个名字。
    let SpawnedSubagent {
        session_id,
        child_session_id,
        child_agent_path,
        ..
    } = spawned;
    debug_assert_eq!(
        session_id, child_session_id,
        "spawn seed 与 child session id 必须同值（ADR-0033 双 ID 收编）"
    );

    // ── 2. Deliver the task as a canonical inter-agent message. The child's
    // turn terminal routes the answer back to this session's mailbox. ──
    host.send_agent_message(SendAgentMessageRequest {
        caller_session_id: &ctx.session_id,
        target: &child_session_id,
        text: &task_text,
        delivery: InterAgentDelivery::Trigger,
    })
    .await
    .map_err(|error| {
        subagent_error(
            "send_error",
            format!("spawn_subagent: task delivery rejected: {error}"),
            "The child session exists; retry with send_message(mode=trigger).",
        )
    })?;
    log::info!(
        "[SUBAGENT] '{name}' child conversation created (seed={session_id}, path={child_agent_path}); task delivered"
    );
    let content = format!(
        "Colleague '{name}' spawned (session {child_session_id}); task delivered. Address it by session id: send_message(to=\"{child_session_id}\"), wait_agent(targets=[\"{child_session_id}\"]), interrupt_agent(target=\"{child_session_id}\"). Its final answer arrives as a message when the turn ends — do not poll."
    );
    Ok(SpawnSubagentOutput {
        session_id: child_session_id,
        name,
        content,
        task_text,
    })
}

fn validate_agent_name(name: &str) -> Result<(), ToolExecutionError> {
    if name.is_empty()
        || name.len() > 64
        || matches!(name, "root" | "." | "..")
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(subagent_error(
            "invalid_agent_name",
            format!(
                "spawn_subagent: invalid agent_name {name:?}; use lowercase [a-z0-9_] segments"
            ),
            "Use a verb+task name such as 'review_code' or 'explore_task'.",
        ));
    }
    Ok(())
}

fn subagent_error(
    code: &str,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> ToolExecutionError {
    let kind = match code {
        "missing_task" => ToolErrorKind::InvalidArguments,
        "host_unavailable" | "send_error" => ToolErrorKind::Unavailable,
        "send_rejected" | "spawn_error" => ToolErrorKind::Execution,
        _ => ToolErrorKind::Custom,
    };
    let mut error = ToolError::new(kind, message).with_hint(hint);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    ToolExecutionError::Recoverable(error)
}

#[cfg(test)]
mod lib_tests;
