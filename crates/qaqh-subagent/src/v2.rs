//! v4.9 P4-3：子代理协作面（agent 五件 + task_* 五件 + goal 三件）的
//! `AsyncTool` v2 迁移（ADR-0049 §决策四）。
//!
//! 每个工具在同一 struct 上实现 [`AsyncTool`]：`spec()` 单源自声明元数据
//! （描述/类别/风险/超时逐字沿用 v1 `TypedTool::meta()` 真值；`routing_hint`
//! 逐字沿用 `session_agent::prompt.rs` Layer 2 路由表）、`resources()` 恒
//! [`ResourceScope::None`]（会话图/任务板/目标状态均为纯会话内存操作，无
//! 路径边界；写类风险由 `spec.risk = Administrative/Write` 承担调度串行）、
//! `run()` 复用 inherent `execute` 业务逻辑并把输出收敛为封闭
//! [`ToolArtifact`]（失败经 `to_v2_failure` 桥映射）。
//!
//! P4-4 删除 v1 trait 后，本文件成为子代理面的唯一实现面。
//!
//! 诚实边界（PARTIAL 登记）：
//! - `list_agents` / `wait_agent` / `task_list` 的多条目输出收敛进 `summary`
//!   文本（封闭契约暂无多条目变体，v4.10 补变体后切换）；
//! - `update_goal` 的 v1 描述（730 字符）超出 P4-0 守卫的 280 红线，按契约
//!   压缩为电报体（语义保留：complete/blocked/paused 三态门槛 +
//!   resume/budget 由用户/系统控制）。

use std::sync::Arc;
use std::time::Duration;

use qaqh_core_vocab::GoalStatus;
use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::artifact::{SubagentOpKind, TaskBoardOpKind};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErasedAsyncTool, ResourceScope, ToolArtifact, ToolDomain, ToolSpec,
};
use qaqh_tool_core::{ToolCallContext, ToolExecutionError, ToolRisk};

use crate::goal::{
    CreateGoalArgs, CreateGoalTool, GetGoalArgs, GetGoalTool, GoalHost, GoalToolOutput,
    UpdateGoalArgs, UpdateGoalTool,
};
use crate::host::{AgentOutcome, ListedAgentStatus, SubagentHost, TaskBoardHost, TaskBoardTask};
use crate::task_tools::{
    TaskClaimArgs, TaskClaimTool, TaskCloseArgs, TaskCloseTool, TaskCreateArgs, TaskCreateTool,
    TaskListArgs, TaskListTool, TaskUpdateArgs, TaskUpdateTool,
};
use crate::{
    AgentMessageArgs, InterruptAgentArgs, InterruptAgentTool, ListAgentsArgs, ListAgentsTool,
    SendMessageTool, SpawnSubagentArgs, SpawnSubagentTool, WAIT_AGENT_MAX_TIMEOUT_MS,
    WaitAgentArgs, WaitAgentTool,
};

// ── 能力常量（13 工具均不在 tool_capabilities 迁移表内 → 保守默认档；守卫测试防漂移）──

/// 保守默认档（`ToolCapabilities::default()` 的字面冻结；守卫测试断言恒等）：
/// 串行、非幂等、5s 取消宽限、workspace 绑定。
const CONSERVATIVE: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(5),
    idempotent: false,
    workspace_bound: true,
    interactive: false,
    image_output: false,
};

/// spec 构造（描述沿用 v1 meta 电报体；hint 沿用 prompt.rs Layer 2 路由表）。
#[allow(clippy::too_many_arguments)]
fn spec_of(
    name: &'static str,
    domain: ToolDomain,
    description: &'static str,
    routing_hint: &'static str,
    category: ToolCategory,
    risk: ToolRisk,
    capabilities: ToolCapabilities,
    default_timeout: Duration,
) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static tool name must be valid"),
        domain,
        description: description.to_owned(),
        routing_hint: Some(routing_hint.to_owned()),
        category,
        risk,
        capabilities,
        output_budget: OutputBudget::default(),
        default_timeout,
    }
}

/// v2 失败桥：inherent 执行的 [`ToolExecutionError`] → 冻结
/// [`qaqh_tool_core::v2::ToolFailure`]。
fn to_failure(error: ToolExecutionError) -> qaqh_tool_core::v2::ToolFailure {
    error.to_v2_failure()
}

/// snake_case 序列化（summary 用的状态词：`active`/`completed`/...）。
fn snake(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "?".to_string())
        .trim_matches('"')
        .to_owned()
}

/// summary 内联长文的诚实截断：保头 256 字符 + 明确截断标记。
fn summarize_text(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(256).collect();
    if chars.next().is_some() {
        format!("{head}…(truncated)")
    } else {
        head
    }
}

/// 状态尾巴：有终态答案给全文（`wait_agent`）或摘要（`list_agents`）；未终态只有状态词。
fn agent_outcome_tail_with(
    status: &ListedAgentStatus,
    outcome: Option<&AgentOutcome>,
    truncate: bool,
) -> String {
    let status = snake(status);
    match outcome {
        Some(outcome) => match outcome.answer.as_deref() {
            Some(answer) if !answer.trim().is_empty() => {
                if truncate {
                    format!("{status} answer={}", summarize_text(answer))
                } else {
                    format!("{status} answer={answer}")
                }
            }
            _ => format!("{status} exit={}", outcome.exit_code),
        },
        None => status,
    }
}

fn agent_outcome_tail(status: &ListedAgentStatus, outcome: Option<&AgentOutcome>) -> String {
    agent_outcome_tail_with(status, outcome, true)
}

/// 任务摘要：id/state/epoch 为主（v1 `TaskOutput::summary_text` 同口径），
/// owner/ready/write_scope 警告在场即补。
fn task_summary(task: &TaskBoardTask) -> String {
    let mut summary = format!(
        "{} [{}] epoch={}",
        task.task_id, task.state, task.claim_epoch
    );
    if let Some(owner) = &task.owner {
        summary.push_str(&format!(" owner={owner}"));
    }
    if task.ready {
        summary.push_str(" ready");
    }
    if !task.write_scope_warnings.is_empty() {
        summary.push_str(&format!(
            " warnings={}",
            task.write_scope_warnings.join(", ")
        ));
    }
    summary
}

// ── spawn_subagent ──────────────────────────────────────────────────────

impl AsyncTool for SpawnSubagentTool {
    type Args = SpawnSubagentArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "spawn_subagent",
            ToolDomain::Subagent,
            "Spawn a colleague conversation for a focused task, delivered immediately. Returns the child session id — the only address (send_message/wait_agent/interrupt_agent). The final answer arrives as a message at turn end; do not poll. mode: fresh (default) | fork (inherits turns).",
            "spawn_subagent: Start a colleague conversation for an isolated task.",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(180),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = SpawnSubagentTool {
            host: Arc::clone(&self.host),
        };
        Box::pin(async move { spawn_artifact_of(&tool, &ctx, args).await })
    }
}

/// spawn 事实收敛：session_id/name 结构化（模型面寻址权威），content 全句进
/// summary，同时保留 `task_text` 供 runtime 发出 `SubagentSpawned` effect。
async fn spawn_artifact_of(
    tool: &SpawnSubagentTool,
    ctx: &Arc<ToolCallContext>,
    args: SpawnSubagentArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(ctx, args).await.map_err(to_failure)?;
    Ok(ToolArtifact::SubagentOp {
        op: SubagentOpKind::Spawned,
        session_id: output.session_id.clone(),
        name: Some(output.name.clone()),
        summary: output.content.clone(),
        task_text: Some(output.task_text.clone()),
    })
}

// ── send_message ────────────────────────────────────────────────────────

impl AsyncTool for SendMessageTool {
    type Args = AgentMessageArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "send_message",
            ToolDomain::Subagent,
            "Send a canonical message to another conversation. `to`: session id (preferred; required cross-root) or AgentPath. mode: trigger (default, starts an idle turn) | queue (next turn boundary, no wake) | steer (merge into the running turn).",
            "send_message: Message a teammate by session id (queue/trigger/steer).",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = SendMessageTool {
            host: Arc::clone(&self.host),
        };
        Box::pin(async move {
            tool.execute(&ctx, args).await.map_err(to_failure).map(|output| {
                ToolArtifact::SubagentOp {
                    op: SubagentOpKind::Messaged,
                    session_id: output.recipient.clone(),
                    name: None,
                    // message_id 是 v1 结构化字段，收敛进 summary 文本保审计可溯。
                    summary: format!(
                        "{} (message_id={})",
                        output.summary_text(),
                        output.message_id
                    ),
                    task_text: None,
                }
            })
        })
    }
}

// ── wait_agent ──────────────────────────────────────────────────────────

impl AsyncTool for WaitAgentTool {
    type Args = WaitAgentArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "wait_agent",
            ToolDomain::Subagent,
            "Wait for the given colleagues to finish. Returns each target's status and terminal outcome (final answer) once every target finished — use this instead of polling. Targets are session ids (from spawn_subagent/list_agents).",
            "wait_agent: Wait for teammates to finish; returns their terminal outcomes.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            CONSERVATIVE,
            // 与 v1 meta 同源：descriptor 不得在合法长等待返回前杀掉调用。
            Duration::from_millis(WAIT_AGENT_MAX_TIMEOUT_MS),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = WaitAgentTool {
            host: Arc::clone(&self.host),
        };
        Box::pin(async move { wait_artifact_of(&tool, &ctx, args).await })
    }
}

/// wait 事实收敛：保留子代理完整终态答案（由 `project_model` 按输出预算裁剪）。
async fn wait_artifact_of(
    tool: &WaitAgentTool,
    ctx: &Arc<ToolCallContext>,
    args: WaitAgentArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(ctx, args).await.map_err(to_failure)?;
    let session_id = output
        .agents
        .iter()
        .map(|agent| agent.agent_path.clone())
        .collect::<Vec<_>>()
        .join(",");
    let detail = output
        .agents
        .iter()
        .map(|agent| {
            format!(
                "{}={}",
                agent.agent_path,
                agent_outcome_tail_with(&agent.status, agent.outcome.as_ref(), false)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let summary = if detail.is_empty() {
        output.message
    } else {
        format!("{} [{}]", output.message, detail)
    };
    Ok(ToolArtifact::SubagentOp {
        op: SubagentOpKind::Waited,
        session_id,
        name: None,
        summary,
        task_text: None,
    })
}

// ── list_agents ─────────────────────────────────────────────────────────

impl AsyncTool for ListAgentsTool {
    type Args = ListAgentsArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "list_agents",
            ToolDomain::Subagent,
            "List logical agents under a path prefix (default /root): status, residency, terminal outcome — check a teammate before steering it. agent_id IS the session id (send_message/wait_agent/interrupt_agent). Sessions in other root trees are not enumerated; reach them by session id.",
            "list_agents: List logical agents and their status before steering them.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = ListAgentsTool {
            host: Arc::clone(&self.host),
        };
        Box::pin(async move { list_artifact_of(&tool, &ctx, args).await })
    }
}

/// list 事实收敛：无单值 session_id（多条目），逐条路径+状态+终态收敛进
/// summary（PARTIAL 登记）。
async fn list_artifact_of(
    tool: &ListAgentsTool,
    ctx: &Arc<ToolCallContext>,
    args: ListAgentsArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(ctx, args).await.map_err(to_failure)?;
    let detail = output
        .agents
        .iter()
        .map(|agent| {
            format!(
                "{}={}",
                agent.agent_path,
                agent_outcome_tail(&agent.status, agent.outcome.as_ref())
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let summary = if detail.is_empty() {
        output.summary_text()
    } else {
        format!("{}: {}", output.summary_text(), detail)
    };
    Ok(ToolArtifact::SubagentOp {
        op: SubagentOpKind::Listed,
        session_id: String::new(),
        name: None,
        summary,
        task_text: None,
    })
}

// ── interrupt_agent ─────────────────────────────────────────────────────

impl AsyncTool for InterruptAgentTool {
    type Args = InterruptAgentArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "interrupt_agent",
            ToolDomain::Subagent,
            "Interrupt an agent's current turn without deleting its identity. The agent remains available for later messages and follow-up tasks.",
            "interrupt_agent: Interrupt a teammate's current turn without deleting it.",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = InterruptAgentTool {
            host: Arc::clone(&self.host),
        };
        Box::pin(async move {
            tool.execute(&ctx, args).await.map_err(to_failure).map(|output| {
                ToolArtifact::SubagentOp {
                    op: SubagentOpKind::Interrupted,
                    session_id: output.recipient.clone(),
                    name: None,
                    summary: output.summary_text(),
                    task_text: None,
                }
            })
        })
    }
}

// ── task_create ─────────────────────────────────────────────────────────

impl AsyncTool for TaskCreateTool {
    type Args = TaskCreateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "task_create",
            ToolDomain::TaskBoard,
            "Create one unowned pending task on the shared task board. Declare expected write scopes (advisory workspace-relative prefixes) so overlapping in-progress work is flagged.",
            "task_create: Add a task to the shared board with its file scope stated.",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TaskCreateTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::TaskBoardOp {
                op: TaskBoardOpKind::Created,
                task_id: output.task.task_id.clone(),
                summary: task_summary(&output.task),
            })
        })
    }
}

// ── task_claim ──────────────────────────────────────────────────────────

impl AsyncTool for TaskClaimTool {
    type Args = TaskClaimArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "task_claim",
            ToolDomain::TaskBoard,
            "Claim or release a task with compare-and-set claim epochs.",
            "task_claim: Claim a board task with the current claim_epoch (compare-and-set).",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TaskClaimTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::TaskBoardOp {
                op: TaskBoardOpKind::Claimed,
                task_id: output.task.task_id.clone(),
                summary: task_summary(&output.task),
            })
        })
    }
}

// ── task_update ─────────────────────────────────────────────────────────

impl AsyncTool for TaskUpdateTool {
    type Args = TaskUpdateArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "task_update",
            ToolDomain::TaskBoard,
            "Add a dependency, attach an artifact, replace acceptance criteria, or reassign the owner (action=reassign with owner; root-only).",
            "task_update: Edit a board task's status, scope, or dependencies.",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TaskUpdateTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::TaskBoardOp {
                op: TaskBoardOpKind::Updated,
                task_id: output.task.task_id.clone(),
                summary: task_summary(&output.task),
            })
        })
    }
}

// ── task_close ──────────────────────────────────────────────────────────

impl AsyncTool for TaskCloseTool {
    type Args = TaskCloseArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "task_close",
            ToolDomain::TaskBoard,
            "Complete, close, or cancel a task.",
            "task_close: Complete a claimed board task.",
            ToolCategory::Exec,
            ToolRisk::Administrative,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TaskCloseTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(|output| ToolArtifact::TaskBoardOp {
                op: TaskBoardOpKind::Closed,
                task_id: output.task.task_id.clone(),
                summary: task_summary(&output.task),
            })
        })
    }
}

// ── task_list ───────────────────────────────────────────────────────────

impl AsyncTool for TaskListTool {
    type Args = TaskListArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "task_list",
            ToolDomain::TaskBoard,
            "List shared tasks, including readiness, owner, revision, blockers, and write-scope warnings. Filter by state, owner, unowned, or ready; page with cursor/limit.",
            "task_list: Page through the shared task board.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            CONSERVATIVE,
            Duration::from_secs(30),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = TaskListTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || task_list_artifact_of(&tool, &ctx, args))
    }
}

/// task_list 事实收敛：每行携带 `task_id[state] epoch=<n> owner/ready/title/deps/scopes`
/// 供模型直接凭 `claim_epoch` 认领；`next_cursor` 在场即附分页指引。
fn task_list_artifact_of(
    tool: &TaskListTool,
    ctx: &Arc<ToolCallContext>,
    args: TaskListArgs,
) -> Result<ToolArtifact, qaqh_tool_core::v2::ToolFailure> {
    let output = tool.execute(ctx, args).map_err(to_failure)?;
    let rows = output
        .tasks
        .iter()
        .map(|task| {
            let mut row = format!("{}[{}] epoch={}", task.task_id, task.state, task.claim_epoch);
            if let Some(owner) = task.owner.as_deref() {
                row.push_str(&format!(" owner={owner}"));
            }
            if task.ready {
                row.push_str(" ready");
            }
            row.push_str(&format!(" title={:?}", task.title));
            if !task.depends_on.is_empty() {
                row.push_str(&format!(" deps=[{}]", task.depends_on.join(",")));
            }
            if !task.write_scopes.is_empty() {
                row.push_str(&format!(" scopes=[{}]", task.write_scopes.join(",")));
            }
            if !task.write_scope_warnings.is_empty() {
                row.push_str(&format!(
                    " warnings=[{}]",
                    task.write_scope_warnings.join(",")
                ));
            }
            row
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut summary = output.summary_text();
    if !rows.is_empty() {
        summary.push('\n');
        summary.push_str(&rows);
    }
    if let Some(cursor) = output.next_cursor {
        summary.push_str(&format!("\nnext_cursor={cursor}"));
    }
    Ok(ToolArtifact::TaskBoardOp {
        op: TaskBoardOpKind::Listed,
        task_id: String::new(),
        summary,
    })
}

// ── goal 三件 ───────────────────────────────────────────────────────────

impl AsyncTool for CreateGoalTool {
    type Args = CreateGoalArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "create_goal",
            ToolDomain::Goal,
            "Create a goal only when explicitly requested by the user or system/developer instructions; do not infer goals from ordinary tasks. Set token_budget only when an explicit token budget is requested. Fails if an unfinished goal exists; use update_goal only for status.",
            "create_goal: Start a tracked goal when explicitly requested.",
            ToolCategory::Write,
            ToolRisk::Write,
            CONSERVATIVE,
            Duration::from_secs(10),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = CreateGoalTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(goal_artifact)
        })
    }
}

impl AsyncTool for UpdateGoalTool {
    type Args = UpdateGoalArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "update_goal",
            ToolDomain::Goal,
            // v1 meta 描述 730 字符超出 280 红线（P4-0 守卫），按契约压缩为
            // 电报体；complete/blocked/paused 三态门槛与 resume/budget 用户
            // 控制语义保留（PARTIAL 登记的措辞偏离）。
            "Update the goal's status. `complete` only when truly achieved, not on budget pressure alone; `blocked` only after 3+ consecutive blocked goal turns with no meaningful progress; `paused` only at the user's explicit request. Resume/budget/usage states are user-controlled.",
            "update_goal: Set an existing goal's status.",
            ToolCategory::Write,
            ToolRisk::Write,
            CONSERVATIVE,
            Duration::from_secs(10),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = UpdateGoalTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(goal_artifact)
        })
    }
}

impl AsyncTool for GetGoalTool {
    type Args = GetGoalArgs;

    fn spec(&self) -> ToolSpec {
        spec_of(
            "get_goal",
            ToolDomain::Goal,
            "Get the current goal for this session, including status, budgets, token and elapsed-time usage, and remaining token budget.",
            "get_goal: Read the current goal status and budgets.",
            ToolCategory::Read,
            ToolRisk::ReadOnly,
            CONSERVATIVE,
            Duration::from_secs(10),
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let tool = GetGoalTool {
            host: Arc::clone(&self.host),
        };
        qaqh_tool_core::v2::spawn_blocking_tool(move || {
            tool.execute(&ctx, args).map_err(to_failure).map(goal_artifact)
        })
    }
}

/// goal 事实收敛：status 用 `GoalStatus` 的 snake_case 词（active/paused/
/// blocked/usage_limited/budget_limited/complete；无 goal 时 `none`），
/// objective/用量/余量与 complete 汇报指令进 summary。
///
/// vocab `GoalStatus` 未带 serde rename，[`snake`] 会产出 PascalCase——artifact
/// 的 status 词表是既有口径（测试钉住 `active`/`complete`），经
/// [`goal_status_word`] 显式映射。
fn goal_artifact(output: GoalToolOutput) -> ToolArtifact {
    match &output.goal {
        Some(goal) => {
            let budget = goal
                .token_budget
                .map(|budget| format!("/{budget}"))
                .unwrap_or_default();
            let remaining = output
                .remaining_tokens
                .map(|remaining| remaining.to_string())
                .unwrap_or_else(|| "?".to_string());
            let mut summary = format!(
                "{} (tokens {}{budget}, remaining {remaining})",
                goal.objective, goal.tokens_used
            );
            if let Some(report) = &output.completion_budget_report {
                summary.push_str(" | ");
                summary.push_str(report);
            }
            ToolArtifact::GoalState {
                status: goal_status_word(goal.status).to_string(),
                summary,
            }
        }
        None => ToolArtifact::GoalState {
            status: "none".to_string(),
            summary: "no goal".to_string(),
        },
    }
}

/// `GoalStatus` → artifact status 词表（snake_case，对齐上文注释）。
fn goal_status_word(status: GoalStatus) -> &'static str {
    match status {
        GoalStatus::Active => "active",
        GoalStatus::Paused => "paused",
        GoalStatus::Blocked => "blocked",
        GoalStatus::UsageLimited => "usage_limited",
        GoalStatus::BudgetLimited => "budget_limited",
        GoalStatus::Complete => "complete",
    }
}

// ── 装配入口 ────────────────────────────────────────────────────────────

/// 子代理协作面 v2 全量面（13 件；顺序与 v1 `register` /
/// `register_collaboration_tools` / goal `register` 一致）。
pub fn v2_tools(
    subagent_host: Arc<dyn SubagentHost>,
    task_host: Arc<dyn TaskBoardHost>,
    goal_host: Arc<dyn GoalHost>,
) -> Vec<ErasedAsyncTool> {
    let mut tools = vec![
        ErasedAsyncTool::erase(SpawnSubagentTool { host: Arc::clone(&subagent_host) }),
        ErasedAsyncTool::erase(SendMessageTool { host: Arc::clone(&subagent_host) }),
        ErasedAsyncTool::erase(WaitAgentTool { host: Arc::clone(&subagent_host) }),
        ErasedAsyncTool::erase(ListAgentsTool { host: Arc::clone(&subagent_host) }),
        ErasedAsyncTool::erase(InterruptAgentTool { host: subagent_host }),
    ];
    tools.extend(collaboration_v2_tools(task_host));
    tools.extend(vec![
        ErasedAsyncTool::erase(CreateGoalTool { host: Arc::clone(&goal_host) }),
        ErasedAsyncTool::erase(UpdateGoalTool { host: Arc::clone(&goal_host) }),
        ErasedAsyncTool::erase(GetGoalTool { host: goal_host }),
    ]);
    tools
}

/// 协作面 task_* 五件的 v2 形态（v1 `register_collaboration_tools` 词表
/// 对位；单取协作词表的测试面与提示词预算断言用）。
pub fn collaboration_v2_tools(task_host: Arc<dyn TaskBoardHost>) -> Vec<ErasedAsyncTool> {
    vec![
        ErasedAsyncTool::erase(TaskCreateTool { host: Arc::clone(&task_host) }),
        ErasedAsyncTool::erase(TaskClaimTool { host: Arc::clone(&task_host) }),
        ErasedAsyncTool::erase(TaskUpdateTool { host: Arc::clone(&task_host) }),
        ErasedAsyncTool::erase(TaskCloseTool { host: Arc::clone(&task_host) }),
        ErasedAsyncTool::erase(TaskListTool { host: task_host }),
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicU64, Ordering};

    use qaqh_core_vocab::GoalStatus;
    use qaqh_tool_core::v2::{ErrorDetail, ErrorStage};

    use crate::goal::GoalView;

    use super::*;
    use crate::host::{
        SpawnedSubagent, SentAgentMessage, TaskBoardArtifact, TaskClaimAction, TaskClaimRequest,
        TaskCloseAction, TaskCloseRequest, TaskCreateRequest, TaskListPage, TaskListRequest,
        TaskUpdateAction, TaskUpdateRequest, WaitAgentOutcome,
    };
    use crate::host::{
        InterruptAgentRequest, InterruptedAgent, SendAgentMessageRequest, SpawnSubagentRequest,
        WaitAgentRequest,
    };

    /// 13 工具的元数据真值表（name/domain/hint 与 v1 `meta()` 类别/风险/超时）。
    /// hint 逐字对齐 `qaqh-agent-runtime/src/session_agent/prompt.rs` L77-122
    /// （跨 crate 私有函数，无法依赖钉住；本表即本 crate 侧的钉板）。
    const THIRTEEN: [(&str, ToolDomain, &str, ToolCategory, ToolRisk, u64); 13] = [
        ("spawn_subagent", ToolDomain::Subagent,
         "spawn_subagent: Start a colleague conversation for an isolated task.",
         ToolCategory::Exec, ToolRisk::Administrative, 180_000),
        ("send_message", ToolDomain::Subagent,
         "send_message: Message a teammate by session id (queue/trigger/steer).",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("wait_agent", ToolDomain::Subagent,
         "wait_agent: Wait for teammates to finish; returns their terminal outcomes.",
         ToolCategory::Read, ToolRisk::ReadOnly, 3_600_000),
        ("list_agents", ToolDomain::Subagent,
         "list_agents: List logical agents and their status before steering them.",
         ToolCategory::Read, ToolRisk::ReadOnly, 30_000),
        ("interrupt_agent", ToolDomain::Subagent,
         "interrupt_agent: Interrupt a teammate's current turn without deleting it.",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("task_create", ToolDomain::TaskBoard,
         "task_create: Add a task to the shared board with its file scope stated.",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("task_claim", ToolDomain::TaskBoard,
         "task_claim: Claim a board task with the current claim_epoch (compare-and-set).",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("task_update", ToolDomain::TaskBoard,
         "task_update: Edit a board task's status, scope, or dependencies.",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("task_close", ToolDomain::TaskBoard,
         "task_close: Complete a claimed board task.",
         ToolCategory::Exec, ToolRisk::Administrative, 30_000),
        ("task_list", ToolDomain::TaskBoard,
         "task_list: Page through the shared task board.",
         ToolCategory::Read, ToolRisk::ReadOnly, 30_000),
        ("create_goal", ToolDomain::Goal,
         "create_goal: Start a tracked goal when explicitly requested.",
         ToolCategory::Write, ToolRisk::Write, 10_000),
        ("update_goal", ToolDomain::Goal,
         "update_goal: Set an existing goal's status.",
         ToolCategory::Write, ToolRisk::Write, 10_000),
        ("get_goal", ToolDomain::Goal,
         "get_goal: Read the current goal status and budgets.",
         ToolCategory::Read, ToolRisk::ReadOnly, 10_000),
    ];

    fn noop_subagent_host() -> Arc<dyn SubagentHost> {
        Arc::new(NoopSubagentHost)
    }

    /// spec/decode 面桩：绝不触达真实宿主。
    struct NoopSubagentHost;
    impl SubagentHost for NoopSubagentHost {
        fn spawn_subagent<'a>(
            &'a self,
            _request: SpawnSubagentRequest<'a>,
        ) -> crate::host::HostFuture<'a, Result<SpawnedSubagent, String>> {
            Box::pin(async { Err("stub".to_string()) })
        }
        fn list_agents<'a>(
            &'a self,
            _caller_session_id: &'a str,
            _path_prefix: &'a str,
        ) -> crate::host::HostFuture<'a, Result<Vec<crate::host::ListedAgent>, String>> {
            Box::pin(async { Err("stub".to_string()) })
        }
        fn send_agent_message<'a>(
            &'a self,
            _request: SendAgentMessageRequest<'a>,
        ) -> crate::host::HostFuture<'a, Result<SentAgentMessage, String>> {
            Box::pin(async { Err("stub".to_string()) })
        }
        fn wait_agent<'a>(
            &'a self,
            _request: WaitAgentRequest<'a>,
        ) -> crate::host::HostFuture<'a, Result<WaitAgentOutcome, String>> {
            Box::pin(async { Err("stub".to_string()) })
        }
        fn interrupt_agent<'a>(
            &'a self,
            _request: InterruptAgentRequest<'a>,
        ) -> crate::host::HostFuture<'a, Result<InterruptedAgent, String>> {
            Box::pin(async { Err("stub".to_string()) })
        }
    }

    /// 内存任务板（真实状态机的最小同构：open→claimed→completed + 分页）。
    /// 差异：不派生 write_scope 警告（advisory 面，artifact 端到端不依赖）。
    #[derive(Default)]
    struct MemoryTaskBoard {
        tasks: std::sync::Mutex<Vec<TaskBoardTask>>,
        next_id: AtomicU64,
    }

    impl MemoryTaskBoard {
        fn new() -> Self {
            Self {
                tasks: std::sync::Mutex::new(Vec::new()),
                next_id: AtomicU64::new(1),
            }
        }
    }

    impl TaskBoardHost for MemoryTaskBoard {
        fn task_create(&self, request: TaskCreateRequest<'_>) -> Result<TaskBoardTask, String> {
            let id = format!("t-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
            let task = TaskBoardTask {
                task_id: id,
                title: request.title.to_string(),
                state: "open".to_string(),
                owner: None,
                claim_epoch: 0,
                depends_on: Vec::new(),
                artifacts: Vec::new(),
                acceptance: Vec::new(),
                write_scopes: request.write_scopes.to_vec(),
                ready: false,
                write_scope_warnings: Vec::new(),
                owner_session_id: None,
                result_ref: None,
                created_at_ms: 0,
                updated_at_ms: 0,
            };
            self.tasks
                .lock()
                .map_err(|_| "task board mutex poisoned".to_string())?
                .push(task.clone());
            Ok(task)
        }

        fn task_claim(&self, request: TaskClaimRequest<'_>) -> Result<TaskBoardTask, String> {
            let mut guard = self
                .tasks
                .lock()
                .map_err(|_| "task board mutex poisoned".to_string())?;
            let task = guard
                .iter_mut()
                .find(|task| task.task_id == request.task_id)
                .ok_or_else(|| format!("task {} not found", request.task_id))?;
            match request.action {
                TaskClaimAction::Claim => {
                    if task.state != "open" {
                        return Err(format!("task {} is {}", task.task_id, task.state));
                    }
                    task.state = "claimed".to_string();
                    task.owner = Some(request.caller_session_id.to_string());
                    task.owner_session_id = Some(request.caller_session_id.to_string());
                    task.claim_epoch += 1;
                }
                TaskClaimAction::Release => {
                    if task.state != "claimed" {
                        return Err(format!("task {} is {}", task.task_id, task.state));
                    }
                    task.state = "open".to_string();
                    task.owner = None;
                    task.owner_session_id = None;
                    task.claim_epoch += 1;
                }
            }
            Ok(task.clone())
        }

        fn task_update(&self, request: TaskUpdateRequest<'_>) -> Result<TaskBoardTask, String> {
            let mut guard = self
                .tasks
                .lock()
                .map_err(|_| "task board mutex poisoned".to_string())?;
            let task = guard
                .iter_mut()
                .find(|task| task.task_id == request.task_id)
                .ok_or_else(|| format!("task {} not found", request.task_id))?;
            match request.action {
                TaskUpdateAction::AddDependency => {
                    let dep = request
                        .depends_on
                        .ok_or("add_dependency requires depends_on")?;
                    task.depends_on.push(dep.to_string());
                }
                TaskUpdateAction::AttachArtifact => {
                    let artifact_ref = request
                        .artifact_ref
                        .ok_or("attach_artifact requires artifact_ref")?;
                    task.artifacts.push(TaskBoardArtifact {
                        content_id: artifact_ref.to_string(),
                        media_type: request.media_type.unwrap_or("text/plain").to_string(),
                        added_at_ms: 0,
                    });
                }
                TaskUpdateAction::SetAcceptance => {
                    let acceptance = request
                        .acceptance
                        .ok_or("set_acceptance requires acceptance")?;
                    task.acceptance = acceptance.to_vec();
                }
                TaskUpdateAction::Reassign => {
                    let owner = request.owner.ok_or("reassign requires owner")?;
                    task.owner = Some(owner.to_string());
                    task.owner_session_id = Some(owner.to_string());
                }
            }
            Ok(task.clone())
        }

        fn task_close(&self, request: TaskCloseRequest<'_>) -> Result<TaskBoardTask, String> {
            let mut guard = self
                .tasks
                .lock()
                .map_err(|_| "task board mutex poisoned".to_string())?;
            let task = guard
                .iter_mut()
                .find(|task| task.task_id == request.task_id)
                .ok_or_else(|| format!("task {} not found", request.task_id))?;
            match request.action {
                TaskCloseAction::Complete => {
                    if task.state != "claimed" {
                        return Err(format!("task {} is {}", task.task_id, task.state));
                    }
                    task.state = "completed".to_string();
                    task.result_ref = request.result_ref.map(str::to_string);
                }
                TaskCloseAction::Close => task.state = "closed".to_string(),
                TaskCloseAction::Cancel => task.state = "cancelled".to_string(),
            }
            Ok(task.clone())
        }

        fn task_list(&self, request: TaskListRequest<'_>) -> Result<TaskListPage, String> {
            let guard = self
                .tasks
                .lock()
                .map_err(|_| "task board mutex poisoned".to_string())?;
            let filtered: Vec<TaskBoardTask> = guard
                .iter()
                .filter(|task| {
                    request.state.map(|state| task.state == state).unwrap_or(true)
                        && request
                            .owner
                            .map(|owner| {
                                task.owner.as_deref() == Some(owner)
                                    || task.owner_session_id.as_deref() == Some(owner)
                            })
                            .unwrap_or(true)
                        && request
                            .unowned
                            .map(|unowned| task.owner.is_none() == unowned)
                            .unwrap_or(true)
                        && request.ready.map(|ready| task.ready == ready).unwrap_or(true)
                })
                .cloned()
                .collect();
            let cursor = request.cursor.unwrap_or(0) as usize;
            let limit = request.limit.unwrap_or(50).clamp(1, 100) as usize;
            let next_cursor = if cursor + limit < filtered.len() {
                Some((cursor + limit) as u64)
            } else {
                None
            };
            let tasks = filtered
                .into_iter()
                .skip(cursor)
                .take(limit)
                .collect();
            Ok(TaskListPage { tasks, next_cursor })
        }
    }

    /// 内存 goal 宿主（DB 权威语义的最小同构：未完成 goal 独占）。
    #[derive(Default)]
    struct MemoryGoalHost {
        goal: std::sync::Mutex<Option<GoalView>>,
    }

    impl GoalHost for MemoryGoalHost {
        fn create_goal(
            &self,
            session_id: &str,
            objective: &str,
            token_budget: Option<u64>,
        ) -> Result<GoalView, String> {
            let mut guard = self
                .goal
                .lock()
                .map_err(|_| "goal mutex poisoned".to_string())?;
            if guard
                .as_ref()
                .is_some_and(|goal| goal.status == GoalStatus::Active)
            {
                return Err("an unfinished goal already exists".to_string());
            }
            let view = GoalView {
                goal_id: "g-1".to_string(),
                session_id: session_id.to_string(),
                objective: objective.to_string(),
                status: GoalStatus::Active,
                token_budget,
                tokens_used: 0,
                time_used_ms: 0,
                created_at_ms: 0,
                updated_at_ms: 0,
            };
            *guard = Some(view.clone());
            Ok(view)
        }

        fn update_goal_status(
            &self,
            _session_id: &str,
            status: GoalStatus,
        ) -> Result<GoalView, String> {
            let mut guard = self
                .goal
                .lock()
                .map_err(|_| "goal mutex poisoned".to_string())?;
            let view = guard.as_mut().ok_or("no goal to update")?;
            view.status = status;
            Ok(view.clone())
        }

        fn get_goal(&self, _session_id: &str) -> Result<Option<GoalView>, String> {
            Ok(self
                .goal
                .lock()
                .map_err(|_| "goal mutex poisoned".to_string())?
                .clone())
        }
    }

    fn v2_ctx() -> Arc<ToolCallContext> {
        Arc::new(ToolCallContext {
            call_id: "c-v2".to_string(),
            session_id: "parent-seed".to_string(),
            workspace_root: std::path::PathBuf::from("/tmp/qaqh-v2-test"),
            permission_level: qaqh_workspace::permission::PermissionLevel::SkipPermissions,
            sandbox: qaqh_tool_core::tool_api::SandboxMode::Main,
            sandbox_spec: qaqh_tool_core::tool_api::SandboxSpec::workspace_write(
                std::path::PathBuf::from("/tmp/qaqh-v2-test"),
            ),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::from_secs(30),
            cancellation: qaqh_tool_core::tool_api::CancellationToken::new(),
            exec_progress: None,
            exec_host: None,
            official_web: None,
            source: qaqh_tool_core::tool_api::ToolCallSource::Model,
        })
    }

    fn tools_under_test() -> Vec<ErasedAsyncTool> {
        v2_tools(
            noop_subagent_host(),
            Arc::new(MemoryTaskBoard::new()),
            Arc::new(MemoryGoalHost::default()),
        )
    }

    fn find_tool<'a>(tools: &'a [ErasedAsyncTool], name: &str) -> &'a ErasedAsyncTool {
        tools
            .iter()
            .find(|tool| tool.spec().name.as_str() == name)
            .unwrap_or_else(|| panic!("{name} must be assembled"))
    }

    /// 端到端执行助手：解码 + await（`BoxToolFuture` 是 'static，不借用工具）。
    async fn run_erased(
        tools: &[ErasedAsyncTool],
        name: &str,
        ctx: Arc<ToolCallContext>,
        raw: serde_json::Value,
    ) -> ToolArtifact {
        let tool = find_tool(tools, name);
        tool.run(ctx, &raw)
            .unwrap_or_else(|failure| panic!("{name} decode: {failure:?}"))
            .await
            .unwrap_or_else(|failure| panic!("{name} run: {failure:?}"))
    }

    // ── 1. spec 全量声明 + 元数据真值 ────────────────────────────────────

    #[test]
    fn all_thirteen_specs_are_declared_with_pinned_metadata() {
        let tools = tools_under_test();
        assert_eq!(tools.len(), THIRTEEN.len());
        for (tool, (name, domain, hint, category, risk, timeout_ms)) in
            tools.iter().zip(THIRTEEN)
        {
            let spec = tool.spec();
            assert_eq!(spec.name.as_str(), name);
            assert_eq!(spec.domain, domain, "{name} domain drift");
            assert_eq!(
                spec.routing_hint.as_deref(),
                Some(hint),
                "{name} routing_hint must match prompt.rs Layer 2 verbatim"
            );
            assert!(
                !spec.description.is_empty()
                    && spec.description.chars().count() <= 280,
                "{name} description must stay within the 280-char guard"
            );
            assert_eq!(spec.category, category, "{name} category drift vs v1 meta");
            assert_eq!(spec.risk, risk, "{name} risk drift vs v1 meta");
            assert_eq!(
                spec.default_timeout,
                Duration::from_millis(timeout_ms),
                "{name} default_timeout drift vs v1 meta"
            );
        }
    }

    // ── 2. 能力守卫：13 工具均不在迁移表内 → 保守默认档 ──────────────────

    #[test]
    fn capability_guard_conservative_default() {
        // v4.9 P4-4：迁移表已处决——能力声明单源在各 spec 上，本守卫只锁
        // 「子代理面保持保守默认档」（串行、非幂等）。
        let tools = tools_under_test();
        for tool in &tools {
            let spec = tool.spec();
            assert_eq!(
                spec.capabilities,
                ToolCapabilities::default(),
                "{} capabilities must equal ToolCapabilities::default()",
                spec.name.as_str()
            );
        }
        // 本地常量与运行时 default 恒等（防手写漂移）。
        assert_eq!(CONSERVATIVE, ToolCapabilities::default());
    }

    // ── 3. resources 全 None + 13 套参数 schema 的解码冒烟 ───────────────

    #[test]
    fn resources_are_none_for_all_thirteen() {
        let tools = tools_under_test();
        let samples: &[(&str, serde_json::Value)] = &[
            ("spawn_subagent", serde_json::json!({ "task_description": "demo" })),
            ("send_message", serde_json::json!({ "to": "s-1", "message": "hi" })),
            ("wait_agent", serde_json::json!({ "targets": ["s-1"] })),
            ("list_agents", serde_json::json!({ "path_prefix": "/root" })),
            ("interrupt_agent", serde_json::json!({ "target": "s-1" })),
            ("task_create", serde_json::json!({ "title": "t" })),
            ("task_claim", serde_json::json!({ "task_id": "t-1", "action": "claim" })),
            ("task_update", serde_json::json!({ "task_id": "t-1", "action": "add_dependency", "depends_on": "t-0" })),
            ("task_close", serde_json::json!({ "task_id": "t-1", "action": "complete" })),
            ("task_list", serde_json::json!({ "limit": 10 })),
            ("create_goal", serde_json::json!({ "objective": "obj" })),
            ("update_goal", serde_json::json!({ "status": "complete" })),
            ("get_goal", serde_json::json!({})),
        ];
        assert_eq!(samples.len(), THIRTEEN.len());
        for (name, raw) in samples {
            let tool = find_tool(&tools, name);
            assert_eq!(
                tool.resources(raw),
                ResourceScope::None,
                "{name} must declare no resources (session-graph/task-board/goal ops are pathless)"
            );
        }
    }

    // ── 4. ArgsDecode Fail-Closed ────────────────────────────────────────

    #[test]
    fn args_decode_fails_closed() {
        let ctx = v2_ctx();
        let tools = tools_under_test();
        let decode_failure = |name: &str, raw: serde_json::Value| {
            let tool = find_tool(&tools, name);
            match tool.run(Arc::clone(&ctx), &raw) {
                Err(failure) => failure,
                Ok(_) => panic!("{name} must fail args decode"),
            }
        };
        // deny_unknown_fields 面：未知字段拒绝。
        let spawn = decode_failure(
            "spawn_subagent",
            serde_json::json!({ "task_description": "x", "unexpected": true }),
        );
        assert_eq!(spawn.stage, ErrorStage::ArgsDecode);
        assert!(matches!(spawn.detail, ErrorDetail::FieldViolation { .. }));
        let task = decode_failure("task_create", serde_json::json!({ "title": "t", "nope": 1 }));
        assert_eq!(task.stage, ErrorStage::ArgsDecode);
        assert!(matches!(task.detail, ErrorDetail::FieldViolation { .. }));
        // goal 面 schema 无 deny_unknown_fields，但必选字段缺失同样 Fail-Closed。
        let goal = decode_failure("create_goal", serde_json::json!({}));
        assert_eq!(goal.stage, ErrorStage::ArgsDecode);
        // 词表外状态值拒绝。
        let status = decode_failure("update_goal", serde_json::json!({ "status": "resumed" }));
        assert_eq!(status.stage, ErrorStage::ArgsDecode);
    }

    // ── 5. task 工具端到端（内存任务板） ─────────────────────────────────

    #[tokio::test]
    async fn task_board_tools_end_to_end_through_erased_surface() {
        let tools = v2_tools(
            noop_subagent_host(),
            Arc::new(MemoryTaskBoard::new()),
            Arc::new(MemoryGoalHost::default()),
        );
        let ctx = v2_ctx();

        let created = run_erased(&tools, "task_create", Arc::clone(&ctx), serde_json::json!({
            "title": "fix bug", "write_scopes": ["src/api"]
        })).await;
        let ToolArtifact::TaskBoardOp { op, task_id, summary } = created else {
            panic!("task_create must produce TaskBoardOp");
        };
        assert_eq!(op, TaskBoardOpKind::Created);
        assert_eq!(task_id, "t-1");
        assert!(summary.contains("t-1 [open]"), "unexpected summary: {summary}");

        let claimed = run_erased(&tools, "task_claim", Arc::clone(&ctx), serde_json::json!({
            "task_id": "t-1", "action": "claim"
        })).await;
        let ToolArtifact::TaskBoardOp { op, task_id, summary } = claimed else {
            panic!("task_claim must produce TaskBoardOp");
        };
        assert_eq!(op, TaskBoardOpKind::Claimed);
        assert_eq!(task_id, "t-1");
        assert!(summary.contains("[claimed]") && summary.contains("owner=parent-seed"),
            "unexpected summary: {summary}");

        let updated = run_erased(&tools, "task_update", Arc::clone(&ctx), serde_json::json!({
            "task_id": "t-1", "action": "set_acceptance", "acceptance": ["tests pass"]
        })).await;
        let ToolArtifact::TaskBoardOp { op, summary, .. } = updated else {
            panic!("task_update must produce TaskBoardOp");
        };
        assert_eq!(op, TaskBoardOpKind::Updated);
        assert!(summary.contains("[claimed]") && summary.contains("epoch=1"),
            "unexpected summary: {summary}");

        let listed = run_erased(&tools, "task_list", Arc::clone(&ctx), serde_json::json!({
            "state": "claimed", "limit": 10
        })).await;
        let ToolArtifact::TaskBoardOp { op, task_id, summary } = listed else {
            panic!("task_list must produce TaskBoardOp");
        };
        assert_eq!(op, TaskBoardOpKind::Listed);
        assert!(task_id.is_empty(), "list has no single task id: {task_id}");
        assert!(
            summary.starts_with("1 task(s)") && summary.contains("t-1[claimed]"),
            "multi-entry list must converge into summary: {summary}"
        );

        let closed = run_erased(&tools, "task_close", Arc::clone(&ctx), serde_json::json!({
            "task_id": "t-1", "action": "complete", "result_ref": "sha:abc"
        })).await;
        let ToolArtifact::TaskBoardOp { op, task_id, summary } = closed else {
            panic!("task_close must produce TaskBoardOp");
        };
        assert_eq!(op, TaskBoardOpKind::Closed);
        assert_eq!(task_id, "t-1");
        assert!(summary.contains("[completed]"), "unexpected summary: {summary}");
    }

    // ── 6. goal 工具端到端（内存 goal 宿主） ─────────────────────────────

    #[tokio::test]
    async fn goal_tools_end_to_end_through_erased_surface() {
        let tools = v2_tools(
            noop_subagent_host(),
            Arc::new(MemoryTaskBoard::new()),
            Arc::new(MemoryGoalHost::default()),
        );
        let ctx = v2_ctx();

        let created = run_erased(&tools, "create_goal", Arc::clone(&ctx), serde_json::json!({
            "objective": "ship v4.9 tool surface", "token_budget": 1234
        })).await;
        let ToolArtifact::GoalState { status, summary } = created else {
            panic!("create_goal must produce GoalState");
        };
        assert_eq!(status, "active");
        assert!(
            summary.contains("ship v4.9 tool surface")
                && summary.contains("/1234")
                && summary.contains("remaining 1234"),
            "unexpected summary: {summary}"
        );

        let read = run_erased(&tools, "get_goal", Arc::clone(&ctx), serde_json::json!({})).await;
        let ToolArtifact::GoalState { status, .. } = read else {
            panic!("get_goal must produce GoalState");
        };
        assert_eq!(status, "active");

        let updated = run_erased(&tools, "update_goal", Arc::clone(&ctx), serde_json::json!({
            "status": "complete"
        })).await;
        let ToolArtifact::GoalState { status, summary } = updated else {
            panic!("update_goal must produce GoalState");
        };
        assert_eq!(status, "complete");
        assert!(
            summary.contains("Goal achieved"),
            "complete must carry the budget report instruction: {summary}"
        );

        let read_again =
            run_erased(&tools, "get_goal", Arc::clone(&ctx), serde_json::json!({})).await;
        let ToolArtifact::GoalState { status, .. } = read_again else {
            panic!("get_goal must produce GoalState");
        };
        assert_eq!(status, "complete");
    }

    // ── 7. 执行期失败经 to_v2_failure 桥的精确映射 ───────────────────────

    #[tokio::test]
    async fn v1_execution_failures_bridge_to_precise_v2_failures() {
        let tools = tools_under_test();
        // wait_agent 空 targets：v1 侧拒绝（宿主未被触达），桥映射后仍带恢复提示。
        let failure = find_tool(&tools, "wait_agent")
            .run(v2_ctx(), &serde_json::json!({ "targets": [] }))
            .expect("args must decode")
            .await
            .expect_err("empty targets must fail");
        assert_eq!(failure.stage, ErrorStage::Execution);
        assert_eq!(failure.code.as_str(), "resource_missing");
        assert!(failure.recovery_hint.is_some());
    }
}
