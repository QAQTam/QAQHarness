
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use qaqh_core_vocab::ExecSessionState;
use qaqh_ringing_v3::{CodeDeltaView, ToolArtifactView, ToolEffectView, ToolFailureView, ToolMetricsView};

use super::pump::OwnerPump;
use crate::db::DbError;

pub(crate) const EXEC_OUTPUT_COALESCE_WINDOW: Duration = Duration::from_millis(20);
pub(crate) const EXEC_OUTPUT_COALESCE_MAX_BYTES: usize = 256 * 1024;

pub(crate) const TOOL_OUTPUT_INLINE_MAX_BYTES: usize = 32 * 1024;

pub(crate) type OwnerRequestFuture = Pin<Box<dyn Future<Output = Result<(), DbError>> + Send>>;

pub(crate) type OwnerRequest = Box<dyn FnOnce(std::sync::Arc<OwnerPump>) -> OwnerRequestFuture + Send>;

pub(crate) enum OwnerMsg {
    Request(OwnerRequest),

    Output {
        call_id: String,
        text: String,
        queued: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    },

    Settle(Box<ToolSettlement>),

    ExecSessionUpsert(Box<ExecSessionUpsert>),

    ExecSessionOutput {
        exec_session_id: String,
        start_offset: u64,
        end_offset: u64,
        text: String,
        next_offset: u64,

        output_preview: std::sync::Arc<str>,
        preview_start_offset: u64,
        capture_omitted_bytes: u64,
        stream_dropped_bytes: u64,
    },

    ExecSessionSettle(Box<ExecSessionSettlement>),
}

#[derive(Debug, thiserror::Error)]
pub enum MetadataPatchError {
    #[error("session {session_id} not found")]
    NotFound { session_id: String },
    #[error("settings revision conflict: expected {expected}, current {actual}")]
    RevisionConflict { expected: u64, actual: u64 },
    #[error("{0}")]
    Storage(String),
}

pub struct ToolSettlement {
    pub call_id: String,
    pub tool_name: String,
    pub args_json: Option<String>,

    pub status: &'static str,
    pub output_text: Option<String>,
    pub output_truncated: bool,
    pub diff_text: Option<String>,
    pub metrics: Option<ToolMetricsView>,
    pub code_delta: Option<CodeDeltaView>,
    pub effects: Vec<ToolEffectView>,
    pub view: Option<ToolArtifactView>,
    pub failure: Option<ToolFailureView>,
    pub exec_session_id: Option<String>,
    pub interaction_id: Option<String>,
}

pub struct ExecSessionUpsert {
    pub exec_session_id: String,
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
    pub output_complete: bool,
    pub output_preview: String,
    pub preview_start_offset: u64,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
}

pub struct ExecSessionSettlement {
    pub exec_session_id: String,

    pub state: ExecSessionState,
    pub finished_at_ms: i64,
    pub output_complete: bool,

    pub output_content_id: Option<String>,

    pub output_text: Option<String>,
    pub output_truncated: bool,

    pub output_preview: String,
    pub preview_start_offset: u64,
}
