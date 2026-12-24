//! TUI 自有的**投影类型**（transcript 视图模型）。
//!
//! 这里的每一个类型都是本仓的展示词汇，不是线缆形状：它们由 RingingV3 的
//! `SessionSnapshot` / `SessionEvent` / `BlockView` / `ToolCallView` /
//! `ToolArtifactView`（`crate::protocol` 转出）**单向派生**，绝不回传、绝不参与
//! 序列化协商。历史上这里曾同时承载一套「离线时间线 wire」（`TimelineEntry` /
//! `TimelineEvent` / `TimelinePage`）+ 一套「工具 display 投影」（`TimelineToolDisplay`
//! /`Header`/`Body`），两层都在 `v4.x` 被后端退役：前者由 `SessionEvent` 取代，
//! 后者由 `ADR-0046` 的 `ToolArtifactView` 取代。两层销毁后本模块只剩渲染层真正
//! 需要的枚举与计数，`ui/v2/adapter.rs` 直接吃 `ToolArtifactView` 出富卡片。

use crate::protocol::{PermissionRequestView, ToolFailureView, ToolMetricsView};

/// 块种类（渲染分派键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineBlockKind {
    /// 模型推理。
    Reasoning,
    /// 模型答案。
    Text,
    /// 工具调用/结果（同块内成对渲染）。
    Tool,
    /// 系统提示/横幅。
    Notice,
}

/// 块状态：答案/推理块在 `BlockFinal` 后封口，工具块在终态后封口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineBlockState {
    /// 仍在流式写入。
    Open,
    /// 已封口，内容不再变化。
    Sealed,
}

/// 工具卡状态（`ToolCallStatus` 的展示投影）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineToolState {
    /// 已声明、尚未执行。
    Prepared,
    /// 执行中（含等待交互）。
    Running,
    /// 成功。
    Succeeded,
    /// 失败。
    Failed,
    /// 已取消。
    Cancelled,
    /// 已交还控制权（长驻命令 yielded）。
    Backgrounded,
}

/// 回合状态（`TurnTerminal` / `TurnPhase` 的展示投影）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineTurnState {
    /// 进行中。
    Running,
    /// 正常完成。
    Completed,
    /// 失败。
    Failed,
    /// 取消。
    Cancelled,
}

/// 失败卡（渲染层只说「哪一步、什么码、还能不能救」）。
///
/// 源自 [`ToolFailureView`]：内核已做脱敏，物理不含底层 error 链。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineFailure {
    /// 失败阶段（稳定 snake_case）。
    pub code: String,
    /// 人类可读摘要。
    pub message: String,
    /// 是否值得重试。
    pub retryable: bool,
    /// 面向恢复的提示。
    pub recovery_hint: Option<String>,
}

impl From<&ToolFailureView> for TimelineFailure {
    fn from(view: &ToolFailureView) -> Self {
        Self {
            code: if view.stage.is_empty() {
                view.code.clone()
            } else {
                format!("{}:{}", view.stage, view.code)
            },
            message: view.summary.clone(),
            retryable: view.retryable,
            recovery_hint: view.recovery_hint.clone(),
        }
    }
}

/// 权限审批详情（审批卡渲染读它，不再解析工具正文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineToolPermission {
    /// 请求权限的工具名。
    pub tool_name: String,
    /// 动作摘要。
    pub action_summary: Option<String>,
    /// 模型主动请求提权的理由。
    pub justification: Option<String>,
    /// 触发审批的原因。
    pub reason: String,
    /// 涉及路径列表。
    pub paths: Vec<String>,
    /// 权限类别（`read` / `write` / `exec` / `net`）。
    pub category: String,
    /// 风险等级（`1..=4`）。
    pub level: u8,
    /// 风险评估（`low` / `medium` / `high`）。
    pub risk: String,
    /// 放行后果说明。
    pub consequence: String,
}

impl From<&PermissionRequestView> for TimelineToolPermission {
    fn from(view: &PermissionRequestView) -> Self {
        Self {
            tool_name: view.tool_name.clone(),
            action_summary: view.action_summary.clone(),
            justification: view.justification.clone(),
            reason: view.reason.clone(),
            paths: view.paths.clone(),
            category: view.category.clone(),
            level: view.level,
            risk: view.risk.clone(),
            consequence: view.consequence.clone(),
        }
    }
}

/// 工具执行度量（耗时 / 字节数 / 重试次数）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimelineToolMetrics {
    /// 耗时毫秒。
    pub elapsed_ms: u64,
    /// 权威输出总字节数。
    pub output_bytes: u64,
    /// 重试次数。
    pub retry_count: u32,
}

impl From<&ToolMetricsView> for TimelineToolMetrics {
    fn from(view: &ToolMetricsView) -> Self {
        Self {
            elapsed_ms: view.finished_at_ms.saturating_sub(view.started_at_ms),
            output_bytes: view.output_bytes,
            retry_count: view.retry_count,
        }
    }
}

/// 工具卡（`ToolCallView` 的展示镜像，`progress` 独立可追加）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineTool {
    /// 调用 id。
    pub tool_call_id: String,
    /// 工具名。
    pub name: String,
    /// 状态。
    pub state: TimelineToolState,
    /// 模型提供的短意图摘要。
    pub summary: Option<String>,
    /// 参数 JSON 全文。
    pub args_json: Option<String>,
    /// 权威输出全文。
    pub output: Option<String>,
    /// unified diff。
    pub diff: Option<String>,
    /// 流式进度（exec 输出等）。
    pub progress: String,
    /// 进度是否已按展示上限截断。
    pub progress_truncated: bool,
    /// 进度流标识（`stdout`/`stderr`/`mixed`；未知为 `None`）。
    pub progress_stream: Option<String>,
    /// 累计观测字节（含被裁剪前）。
    pub progress_bytes_total: u64,
    /// 执行度量。
    pub metrics: Option<TimelineToolMetrics>,
    /// 失败卡。
    pub failure: Option<TimelineFailure>,
    /// 权限审批详情。
    pub permission: Option<TimelineToolPermission>,
    /// 退出码。
    pub exit_code: Option<i32>,
    /// 调用完成时刻（毫秒）。
    pub completed_at_ms: Option<u64>,
    /// 结构化产出视图（富卡片的唯一来源，`ADR-0046`）。
    pub view: Option<crate::protocol::ToolArtifactView>,
    /// 支撑本调用的 exec 会话（bash 家族）；ADR-0087 指针化判据。
    pub exec_session_id: Option<String>,
}