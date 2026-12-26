
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use qaqh_protocol::{ExecOutputSource, ExecSessionState, ExecStopReason};
use qaqh_tool_core::{ExecSessionId, ToolCallOutcome};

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
    pub sandbox_spec: Option<qaqh_config_schema::policy::SandboxSpec>,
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

    pub resource_oom: Option<qaqh_tool_core::tool_api::ResourceOomFact>,

    pub log_path: Option<String>,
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

    pub next_offset: u64,

    pub output_preview: String,

    pub preview_start_offset: u64,

    pub output_complete: bool,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
}

impl ExecSessionView {
    pub fn is_terminal(&self) -> bool {
        self.state != ExecSessionState::Running
    }
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StopPending {
    Interrupt,
    Terminate,
    TurnCancel,
    Timeout,
    Shutdown,
}

impl StopPending {

    pub(super) fn from_public(reason: ExecStopReason) -> Self {
        match reason {
            ExecStopReason::UserStop => Self::Interrupt,
            ExecStopReason::TurnCancelled => Self::TurnCancel,
            ExecStopReason::IdleTimeout | ExecStopReason::QuotaExceeded => Self::Terminate,
            ExecStopReason::Shutdown => Self::Shutdown,
        }
    }

    pub(super) fn reported_reason(self) -> ExecStopReason {
        match self {
            Self::Interrupt => ExecStopReason::UserStop,
            Self::TurnCancel => ExecStopReason::TurnCancelled,
            Self::Terminate => ExecStopReason::IdleTimeout,
            Self::Shutdown | Self::Timeout => ExecStopReason::Shutdown,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InterruptedReason {
    DaemonRestart,
    LostExecution,
    UpgradeStateUnknown,
}

impl InterruptedReason {

    pub(super) fn report_label(self) -> &'static str {
        match self {
            Self::DaemonRestart => "daemon_restart",
            Self::LostExecution => "lost_execution",
            Self::UpgradeStateUnknown => "upgrade_state_unknown",
        }
    }
}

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
