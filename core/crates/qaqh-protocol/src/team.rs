//! 会话目标（Goal）、待办（Todo）、团队协作（Team）与技能目录（Skills）视图 DTO。
//!
//! `ADR-0053` 平等队友体系：稳定逻辑成员 [`TeammateView`]（`team_id + member_id +
//! name` 扁平路由，链头指针 `head_session_id`）取代旧父权层级路径树快照。

use crate::{ContentRef, GoalStatus, SessionId};
use serde::{Deserialize, Serialize};

/// 会话持久目标读模型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalView {
    /// 目标 id。
    pub goal_id: String,
    /// 所属会话 id。
    pub session_id: SessionId,
    /// 目标正文。
    pub objective: String,
    /// 六态状态机。
    pub status: GoalStatus,
    /// 可选 token 预算。
    pub token_budget: Option<u64>,
    /// 累计已用 token。
    pub tokens_used: u64,
    /// 累计运行毫秒。
    pub time_used_ms: u64,
    /// 创建时刻（毫秒）。
    pub created_at_ms: i64,
    /// 更新时刻（毫秒）。
    pub updated_at_ms: i64,
}

/// 团队成员 / 同事状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TeamAgentStatus {
    /// 等待初始化。
    PendingInit,
    /// 执行回合中。
    Running,
    /// 空闲。
    Idle,
    /// 等待用户交互。
    WaitingUser,
    /// 被中断。
    Interrupted,
    /// 已完成。
    Completed,
    /// 出错终结。
    Errored,
    /// 已关闭。
    Shutdown,
    /// 未找到。
    NotFound,
}

/// 团队成员常驻态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TeamAgentResidency {
    /// 已加载在内存。
    Loaded,
    /// 已卸载。
    Unloaded,
}

/// 子代理摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSummary {
    /// 子会话 id。
    pub session_id: SessionId,
    /// 展示昵称。
    pub nickname: Option<String>,
    /// 活动状态。
    pub status: TeamAgentStatus,
    /// 内存常驻态。
    pub residency: TeamAgentResidency,
}

pub use crate::{TodoItemView, TodoStatus};

/// Todo 计数视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoCountsView {
    /// 待办数。
    pub pending: u64,
    /// 进行中数。
    pub in_progress: u64,
    /// 已完成数。
    pub completed: u64,
    /// 已取消数。
    pub cancelled: u64,
    /// 总数。
    pub total: u64,
}

/// 会话待办列表快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoListSnapshot {
    /// 全部条目。
    pub items: Vec<TodoItemView>,
    /// 当前活跃条目 id。
    pub current_id: Option<String>,
    /// 计数摘要。
    pub counts: TodoCountsView,
}

/// 成员交互策略（`ADR-0053`：显式取代旧父权硬拒）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionPolicy {
    /// 默认：受限动作经 `InteractionBroker` 向前端上送审批 / Ask。
    #[default]
    Interactive,
    /// 显式声明的无人值守自主沙箱（受限工具直接拒绝，不上送审批）。
    AutonomousSandbox,
}

/// 成员执行后端（`ADR-0069`：原生 SessionLoop 与 ACP Agent 两条一等通道）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberBackend {
    /// 本守护进程内的原生 `SessionLoop` 会话。
    #[default]
    NativeSession,
    /// 由 `qaqh-core` ACP Client 托管的外部 ACP Agent（如 `agy`）。
    Acp {
        /// ACP Agent 配置标识（如 `"agy"`）。
        agent_id: String,
    },
}

/// 会话在团队名册中的位置。挂在列表摘要上，供侧栏把队友链从用户会话里拿开。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRoster {
    /// `lead` 或 `teammate`。
    pub role: SessionRosterRole,
    /// 队内稳定名称。handoff 后不变。
    pub name: String,
    /// 该成员当前链头。
    pub head_session_id: SessionId,
    /// 同队 lead 的当前链头。
    pub lead_head_session_id: SessionId,
}

/// 名册角色。侧栏不把这两个词画出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionRosterRole {
    /// 用户这条对话的链头所属成员。
    Lead,
    /// lead 拉起的队友，含其 handoff 旧会话。
    Teammate,
}

/// 平等队友视图：稳定逻辑成员 + 当前链头会话指针。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeammateView {
    /// 所属团队 id。
    pub team_id: String,
    /// 稳定成员 id（跨 handoff 链不变）。
    pub member_id: String,
    /// 队内唯一名称。
    pub name: String,
    /// 角色（`lead` / `teammate` 或自定义）。
    pub role: String,
    /// 交互策略。
    pub interaction_policy: InteractionPolicy,
    /// 执行后端。
    pub backend: MemberBackend,
    /// 当前链头会话 id（handoff 后指向后继）。
    pub head_session_id: SessionId,
    /// 终态回传目标成员 id（`None` = 无回执义务）。
    pub reply_to_member_id: Option<String>,
    /// 活动状态。
    pub status: TeamAgentStatus,
    /// 常驻态。
    pub residency: TeamAgentResidency,
}

/// 团队收件箱摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamInboxSummary {
    /// 消息 id。
    pub message_id: String,
    /// 发送方。
    pub author: String,
    /// 接收方。
    pub recipient: String,
    /// 关联任务 id。
    pub task_id: Option<String>,
    /// 投递类别。
    pub delivery: String,
    /// 创建时刻（毫秒）。
    pub created_at_ms: i64,
}

/// 任务板状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    /// 待认领。
    Open,
    /// 已认领执行中。
    Claimed,
    /// 已完成。
    Completed,
    /// 已取消。
    Cancelled,
}

/// 任务视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskView {
    /// 任务 id。
    pub task_id: String,
    /// 标题。
    pub title: String,
    /// 描述引用。
    pub description_ref: Option<ContentRef>,
    /// 当前状态。
    pub state: TaskState,
    /// 当前认领人。
    pub owner: Option<String>,
    /// 认领代际。
    pub claim_epoch: u64,
    /// 依赖任务列表。
    pub depends_on: Vec<String>,
    /// 产物列表。
    pub artifacts: Vec<String>,
    /// 验收标准。
    pub acceptance: Vec<String>,
    /// 写入声明范围。
    pub write_scopes: Vec<String>,
    /// 是否就绪可执行。
    pub ready: bool,
    /// 与进行中任务的写入冲突告警。
    pub write_scope_warnings: Vec<String>,
    /// 结果引用。
    pub result_ref: Option<ContentRef>,
    /// 创建人。
    pub created_by: String,
    /// 创建时刻（毫秒）。
    pub created_at_ms: i64,
    /// 更新时刻（毫秒）。
    pub updated_at_ms: i64,
}

/// 团队任务板快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskBoardSnapshot {
    /// 团队 id。
    pub team_id: Option<String>,
    /// 修订序号。
    pub revision: u64,
    /// 最后事实序号。
    pub last_fact_seq: u64,
    /// 任务条目。
    pub tasks: Vec<TaskView>,
}

/// 团队成员与收件箱快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamSnapshot {
    /// 团队 id（未建队时为 `None`，仅任务板历史可见）。
    pub team_id: Option<String>,
    /// 成员列表（按 `member_id` 索引）。
    pub members: Vec<TeammateView>,
    /// 未读消息。
    pub unread_messages: Vec<TeamInboxSummary>,
    /// 修订序号。
    pub revision: u64,
    /// 最后事实序号。
    pub last_fact_seq: u64,
}

/// 团队全量视图（替代旧 REST `/team`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamOverview {
    /// 查询的会话 id。
    pub session_id: SessionId,
    /// 成员与邮箱快照。
    pub team: TeamSnapshot,
    /// 任务板快照。
    pub tasks: TaskBoardSnapshot,
}

/// 技能目录条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCatalogEntry {
    /// 技能名称。
    pub name: String,
    /// 描述。
    pub description: String,
    /// 作用域（`project` / `user`）。
    pub scope: String,
    /// 来源标签。
    pub origin: String,
    /// 磁盘路径。
    pub path: String,
}

/// 技能扫描诊断条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillCatalogDiagnostic {
    /// 严重度。
    pub severity: String,
    /// 目标路径。
    pub path: String,
    /// 诊断说明。
    pub message: String,
}

/// 技能目录扫描结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsCatalogView {
    /// 已发现技能。
    pub skills: Vec<SkillCatalogEntry>,
    /// 发现期诊断。
    pub diagnostics: Vec<SkillCatalogDiagnostic>,
}
