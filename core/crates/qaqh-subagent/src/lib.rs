
#![cfg_attr(not(test), forbid(unsafe_code))]
#![allow(clippy::result_large_err)]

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

const TEAMMATE_IDENTITY_PROMPT: &str = "\
You are an equal teammate engineer in a QAQ-Harness agent team. Work autonomously on the
assigned task. Completed turns are not automatically forwarded: when finished, report your
result explicitly via `send_message` to the assigning teammate/lead, then give a brief
closing note. Never take unauthorized actions, and complete the task faithfully.";

const WAIT_AGENT_MIN_TIMEOUT_MS: u64 = 1_000;
const WAIT_AGENT_DEFAULT_TIMEOUT_MS: u64 = 30_000;
const WAIT_AGENT_MAX_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnSubagentArgs {
    /// Short description of the task for the teammate.
    task_description: String,
    /// Name for this teammate, verb+task phrase (e.g. 'explore_task', 'review_code').
    #[serde(default)]
    agent_name: Option<String>,
    /// Optional background context to hand to the teammate before the task.
    #[serde(default)]
    context: Option<String>,
    /// Context inheritance: fresh (default) = child does not see this
    /// conversation; fork = the parent's completed turns are seeded into the
    /// child's log (the current in-flight turn is not included).
    #[serde(default)]
    mode: Option<SpawnMode>,
    /// Interaction policy: interactive (default) = privileged actions route
    /// through InteractionBroker for user approval; autonomous_sandbox =
    /// unattended sandbox that denies interactive approvals directly.
    #[serde(default)]
    interaction_policy: Option<SpawnInteractionPolicy>,
}

/// Teammate interaction policy exposed on `spawn_teammate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpawnInteractionPolicy {
    #[default]
    Interactive,
    AutonomousSandbox,
}

impl From<SpawnInteractionPolicy> for qaqh_protocol::InteractionPolicy {
    fn from(value: SpawnInteractionPolicy) -> Self {
        match value {
            SpawnInteractionPolicy::Interactive => Self::Interactive,
            SpawnInteractionPolicy::AutonomousSandbox => Self::AutonomousSandbox,
        }
    }
}

/// Subagent context inheritance mode folded into the single `mode` parameter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpawnMode {
    #[default]
    Fresh,
    Fork,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct SpawnSubagentOutput {
    session_id: String,
    name: String,
    content: String,
    #[serde(skip)]
    #[schemars(skip)]
    task_text: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListAgentsArgs {}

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

    #[allow(clippy::result_large_err)]
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        _args: ListAgentsArgs,
    ) -> Result<ListAgentsOutput, ToolExecutionError> {
        let host = self.host.as_ref();
        let agents = host
            .list_agents(&ctx.session_id)
            .await
            .map_err(|error| {
                subagent_error(
                    "list_error",
                    format!("list_teammates: {error}"),
                    "Check that the caller session belongs to a team.",
                )
            })?;
        Ok(ListAgentsOutput { agents })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentMessageArgs {
    /// Recipient: teammate name, member id or head session id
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

    #[allow(clippy::result_large_err)]
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: AgentMessageArgs,
    ) -> Result<AgentMessageOutput, ToolExecutionError> {
        let delivery = match args.mode.as_deref().map(str::trim) {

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

/// `wait_teammate(targets=...)` 的单个目标快照。
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WaitAgentTarget {
    pub name: String,
    pub status: ListedAgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentOutcome>,
}

pub struct WaitAgentTool {
    pub host: Arc<dyn SubagentHost>,
}

impl WaitAgentTool {

    #[allow(clippy::result_large_err)]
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
                    "wait_teammate timeout_ms must be between {WAIT_AGENT_MIN_TIMEOUT_MS} and \
                     {WAIT_AGENT_MAX_TIMEOUT_MS}"
                ),
                "Use a bounded wait timeout.",
            ));
        }
        let host = self.host.as_ref();
        let should_cancel = || ctx.cancellation.is_cancelled();
        let targets = args.targets;
        if targets.is_empty() {

            return Err(subagent_error(
                "missing_targets",
                "wait_teammate: at least one target session id is required",
                "Pass the session ids returned by spawn_teammate or list_teammates.",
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
                    format!("wait_teammate rejected: {error}"),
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
                "wait_teammate was cancelled",
                "The surrounding turn was cancelled.",
            )),
        }
    }
}

async fn list_agents_in_caller_team(
    host: &dyn SubagentHost,
    caller_session_id: &str,
) -> Vec<ListedAgent> {
    host.list_agents(caller_session_id)
        .await
        .unwrap_or_default()
}

async fn wait_agent_snapshot(
    host: &dyn SubagentHost,
    caller_session_id: &str,
    targets: &[String],
) -> Vec<WaitAgentTarget> {
    if targets.is_empty() {
        return Vec::new();
    }
    let listed = list_agents_in_caller_team(host, caller_session_id).await;
    wait_targets_from_listing(&listed, targets)
}

fn wait_targets_from_listing(listed: &[ListedAgent], targets: &[String]) -> Vec<WaitAgentTarget> {
    if targets.is_empty() {
        return Vec::new();
    }
    targets
        .iter()
        .filter_map(|target| {
            listed
                .iter()
                .find(|agent| {
                    agent.name == *target
                        || agent.member_id == *target
                        || agent.head_session_id == *target
                })
                .map(|agent| WaitAgentTarget {
                    name: agent.name.clone(),
                    status: agent.status,
                    outcome: agent.outcome.clone(),
                })
        })
        .collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InterruptAgentArgs {
    /// Teammate name, member id or head session id (from spawn_teammate/list_teammates).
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

    #[allow(clippy::result_large_err)]
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: InterruptAgentArgs,
    ) -> Result<InterruptAgentOutput, ToolExecutionError> {
        if args.target.trim().is_empty() {
            return Err(subagent_error(
                "missing_target",
                "interrupt_teammate target is required",
                "Provide the target session id (from spawn_teammate/list_teammates) or a teammate name.",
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
                    format!("interrupt_teammate rejected: {error}"),
                    "Self interrupts are forbidden; check the target teammate.",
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
            "Provide the target session id (from spawn_teammate/list_teammates) or a teammate name.",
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

    #[allow(clippy::result_large_err)]
    pub async fn execute(
        &self,
        ctx: &ToolCallContext,
        args: SpawnSubagentArgs,
    ) -> Result<SpawnSubagentOutput, ToolExecutionError> {
        handle_spawn_subagent(&*self.host, ctx, args).await
    }
}

fn build_teammate_task(task_description: &str, context: &str, fork: bool) -> String {
    let visibility = if fork {
        "You are a forked teammate: the lead's completed turns are seeded into your context; you do not see the lead's current in-flight turn."
    } else {
        "You are a fresh teammate: you do not see the lead conversation."
    };
    let mut parts = vec![format!(
        "[SYSTEM]\n{TEAMMATE_IDENTITY_PROMPT}\n{visibility}"
    )];
    if !context.trim().is_empty() {
        parts.push(format!(
            "[CONTEXT]\n<lead_message>\n{}\n</lead_message>",
            context.trim()
        ));
    }
    parts.push(format!("[TASK]\n{}", task_description.trim()));
    parts.join("\n\n")
}

async fn first_free_default_name(host: &dyn SubagentHost, ctx: &ToolCallContext) -> String {
    let listed = list_agents_in_caller_team(host, &ctx.session_id).await;
    let caller_team = listed
        .iter()
        .find(|agent| agent.head_session_id == ctx.session_id)
        .map(|agent| agent.team_id.clone());
    let taken: std::collections::HashSet<String> = listed
        .iter()
        .filter(|agent| {
            caller_team
                .as_ref()
                .is_none_or(|team| agent.team_id == *team)
        })
        .map(|agent| agent.name.clone())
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

        None => first_free_default_name(host, ctx).await,
    };
    validate_agent_name(&name)?;
    let task = args.task_description;
    let context = args.context.unwrap_or_default();
    let fork = args.mode.unwrap_or_default() == SpawnMode::Fork;
    let interaction_policy: qaqh_protocol::InteractionPolicy =
        args.interaction_policy.unwrap_or_default().into();

    let tools: Vec<String> = Vec::new();

    if task.trim().is_empty() {
        return Err(subagent_error(
            "missing_task",
            "spawn_teammate: task_description is required",
            "Provide a task description.",
        ));
    }
    let task_text = build_teammate_task(&task, &context, fork);

    let parent_workspace = ctx.workspace_root.to_string_lossy();
    let workspace = if parent_workspace.is_empty() || parent_workspace == "." {
        None
    } else {
        Some(parent_workspace.into_owned())
    };

    let spawned = host
        .spawn_subagent(SpawnSubagentRequest {
            parent_session_id: &ctx.session_id,
            requested_name: &name,
            tools: &tools,
            selection: None,
            workspace: workspace.as_deref(),
            fork,
            interaction_policy,
        })
        .await
        .map_err(|error| {
            subagent_error(
                "spawn_error",
                format!("spawn_teammate: host rejected spawn: {error}"),
                "Check that the daemon can start teammate sessions.",
            )
        })?;
    if spawned.child_session_id.is_empty() {
        return Err(subagent_error(
            "spawn_error",
            "spawn_teammate: host returned empty seed",
            "Check host/daemon logs.",
        ));
    }

    let SpawnedSubagent {
        child_session_id,
        member_id,
        ..
    } = spawned;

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
            format!("spawn_teammate: task delivery rejected: {error}"),
            "The child session exists; retry with send_message(mode=trigger).",
        )
    })?;
    log::info!(
        "[SUBAGENT] teammate '{name}' session created (member={member_id}, head={child_session_id}); task delivered"
    );
    let content = format!(
        "Colleague '{name}' spawned (session {child_session_id}); task delivered. Address it by name or session id: send_message(to=\"{name}\"), wait_teammate(targets=[\"{child_session_id}\"]), interrupt_teammate(target=\"{child_session_id}\"). Completed turns do not auto-report; teammates reply explicitly via send_message (failures notify automatically). Do not poll."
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
                "spawn_teammate: invalid agent_name {name:?}; use lowercase [a-z0-9_] segments"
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
