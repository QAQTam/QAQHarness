//! 会话级 exec 生命周期类型面（自 `manager.rs` 拆分以控制单文件规模）。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use qaqh_core_vocab::{ExecOutputSource, ExecSessionState, ExecStopReason};
use qaqh_types::{ExecSessionId, ToolCallOutcome};

use super::capture::ExecOutputWatermark;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopResult {
    StopRequested,
    AlreadyFinished,
    NotFound,
}

#[derive(Debug, Clone)]
pub struct ExecSessionStart {
    pub owner_session_id: String,
    pub origin_turn_id: String,
    pub origin_call_id: String,
    pub command: String,
    pub cwd: Option<String>,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub tty: bool,
    pub timeout_ms: Option<u64>,
    pub yield_time_ms: u32,
    pub max_output_bytes: usize,
    pub cancellation: Arc<AtomicBool>,
    pub sandbox_spec: Option<qaqh_types::policy::SandboxSpec>,
}

#[derive(Debug, Clone)]
pub struct ExecSessionResult {
    pub outcome: ToolCallOutcome,
    pub exec_session_id: Option<ExecSessionId>,
    pub output: String,
    pub output_truncated: bool,
    pub omitted_bytes: u64,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub input_bytes_written: Option<usize>,
    /// D1-2 层 3：资源护栏 OOM 终态事实（finalize 阶段归因缓存，经
    /// result_from_core 透传；未命中恒 None）。
    pub resource_oom: Option<qaqh_tool_core::tool_api::ResourceOomFact>,
}

#[derive(Debug, Clone)]
pub struct ExecSessionPoll {
    pub exec_session_id: ExecSessionId,
    pub owner_session_id: String,
    pub chars: String,
    pub yield_time_ms: u32,
    pub max_output_bytes: usize,
    pub cancellation: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecManagerErrorKind {
    QuotaExceeded,
    NotFound,
    WrongOwner,
    InputUnsupported,
    InputTooLarge,
    InputWrite,
    Spawn,
    Shutdown,
}

#[derive(Debug, Clone)]
pub struct ExecManagerError {
    pub kind: ExecManagerErrorKind,
    pub message: String,
    pub bytes_written: usize,
}

impl std::fmt::Display for ExecManagerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ExecManagerError {}

/// 进程工具本地的 exec 会话视图（P5-1：原 contract `ExecSessionView` 的
/// manager-local 化身）。字段名与冻结面一致，agent-runtime 后续以本结构
/// 适配 qaqh-session 的 owner API，不得漂移。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExecSessionView {
    pub id: String,
    pub owner_session_id: String,
    pub origin_turn_id: Option<String>,
    pub origin_call_id: Option<String>,
    pub tty: bool,
    pub command: String,
    pub cwd: Option<String>,
    pub state: ExecSessionState,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    /// 捕获流下一个 offset；客户端按 offset 去重输出块。
    pub next_offset: u64,
    /// UTF-8 边界上的连续尾窗（≤16 KiB）。
    pub output_preview: String,
    /// 尾窗起始 offset。
    pub preview_start_offset: u64,
    /// 捕获是否完整（EOF 已收尾）；与进程终局独立。
    pub output_complete: bool,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
}

impl ExecSessionView {
    pub fn is_terminal(&self) -> bool {
        self.state != ExecSessionState::Running
    }
}

/// The publisher is session-local. Implementations must enqueue lifecycle facts
/// into the owner pump and must not retain a manager lock while doing so.
pub trait ExecSessionPublisher: std::fmt::Debug + Send + Sync + 'static {
    fn upsert(&self, view: ExecSessionView);
    fn output(
        &self,
        exec_session_id: &ExecSessionId,
        start_offset: u64,
        end_offset: u64,
        source: ExecOutputSource,
        text: String,
        watermark: &ExecOutputWatermark,
        stream_dropped_bytes: u64,
    );
    fn finish(&self, view: ExecSessionView, transcript: String, truncated: bool);
}

/// 停止请求阶段的进程控制细节（P5-1：manager-local，非上报状态机；变体名与
/// 原 contract `ExecStopReason` 一致，杀信号选择逻辑不变）。上报状态只走
/// [`ExecSessionState`]：stop-pending 期间上报 Running，
/// 终局由 [`SessionTerminal`] 经 [`report_state`] 映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopPending {
    Interrupt,
    Terminate,
    TurnCancel,
    Timeout,
    Shutdown,
}

impl StopPending {
    /// 公开停止入口的 vocab 原因 → 进程控制细节。杀信号族不变：
    /// Interrupt/TurnCancel 走 interrupt()，Terminate/Timeout/Shutdown 走 kill()。
    pub(super) fn from_public(reason: ExecStopReason) -> Self {
        match reason {
            ExecStopReason::UserStop => Self::Interrupt,
            ExecStopReason::TurnCancelled => Self::TurnCancel,
            ExecStopReason::IdleTimeout | ExecStopReason::QuotaExceeded => Self::Terminate,
            ExecStopReason::Shutdown => Self::Shutdown,
        }
    }

    /// 上报面映射（P5-1 冻结）：Interrupt→UserStop；TurnCancel→TurnCancelled；
    /// Terminate（空闲/配额类强制回收）→IdleTimeout；Shutdown→Shutdown。
    /// Timeout 不落 Killed——终态直接用 vocab `TimedOut`；该分支仅为穷尽性
    /// 保留，`Cancelled` 终局不会以 Timeout 构造。
    pub(super) fn reported_reason(self) -> ExecStopReason {
        match self {
            Self::Interrupt => ExecStopReason::UserStop,
            Self::TurnCancel => ExecStopReason::TurnCancelled,
            Self::Terminate => ExecStopReason::IdleTimeout,
            Self::Shutdown | Self::Timeout => ExecStopReason::Shutdown,
        }
    }
}

/// 管理器内部的中断原因（P5-1：原 contract `ExecInterruptReason` 的
/// manager-local 化身；进程事实丢失，非主动停止）。
/// DaemonRestart/UpgradeStateUnknown 仅由结果映射消费（映射逻辑不动），
/// 管理器自身只构造 LostExecution。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InterruptedReason {
    DaemonRestart,
    LostExecution,
    UpgradeStateUnknown,
}

impl InterruptedReason {
    /// vocab `Failed{reason}` 的脱敏标签（P5-1 冻结字符串）。
    pub(super) fn report_label(self) -> &'static str {
        match self {
            Self::DaemonRestart => "daemon_restart",
            Self::LostExecution => "lost_execution",
            Self::UpgradeStateUnknown => "upgrade_state_unknown",
        }
    }
}

/// 管理器内部的终局事实记录（P5-1：原 contract `ExecSessionOutcome` 的
/// manager-local 化身）。上报映射见 [`report_state`]，模型侧结果映射见
/// `result_from_core`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SessionTerminal {
    Exited {
        exit_code: i32,
    },
    Cancelled {
        reason: StopPending,
        exit_code: Option<i32>,
    },
    TimedOut {
        exit_code: Option<i32>,
    },
    Interrupted {
        reason: InterruptedReason,
    },
}

/// 终局事实 → 上报状态（只允许 vocab 变体）：Exited{code}→Exited{code}；
/// Cancelled{reason, ..}→Killed{reason}；TimedOut→TimedOut；
/// Interrupted{reason}→Failed{reason}（冻结字符串）。
pub(super) fn report_state(terminal: SessionTerminal) -> ExecSessionState {
    match terminal {
        SessionTerminal::Exited { exit_code } => ExecSessionState::Exited { exit_code },
        SessionTerminal::Cancelled { reason, .. } => ExecSessionState::Killed {
            reason: reason.reported_reason(),
        },
        SessionTerminal::TimedOut { .. } => ExecSessionState::TimedOut,
        SessionTerminal::Interrupted { reason } => ExecSessionState::Failed {
            reason: reason.report_label().to_string(),
        },
    }
}
