
#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod execution_contract;
pub mod permission;
pub mod tool_api;
pub mod tool_def;
pub mod tool_mode;
pub mod tool_payload;

pub mod v2;

pub use tool_api::{
    Concurrency, DescriptorError, FatalToolError, Namespace, NativeTextRepresentation, OfficialHit,
    OfficialPage, OfficialWebBackend, OfficialWebTools, OutputBudget, PathArg, SandboxMode,
    SandboxSpec, ToolCallContext, ToolCallSource, ToolCapabilities, ToolDescriptor, ToolError,
    ToolErrorCode, ToolErrorCodeError, ToolErrorKind, ToolExecutionError, ToolExposure, ToolName,
    ToolSource, ToolStatus,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolRisk {
    ReadOnly,
    Write,
    Destructive,
    Administrative,
}

#[derive(Debug, Clone)]
pub enum ToolEffect {

    SubagentSpawned {
        child_session_id: String,
        name: String,
        task_text: String,
    },
}

pub trait JsonArgs {
    fn s(&self, key: &str) -> String;
    fn s_or(&self, key: &str, default: &str) -> String;
    fn opt_bool(&self, key: &str) -> Option<bool>;
}

impl JsonArgs for serde_json::Value {
    fn s(&self, key: &str) -> String {
        self.get(key)
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_default()
    }
    fn s_or(&self, key: &str, default: &str) -> String {
        self.get(key)
            .and_then(|v| v.as_str())
            .map(String::from)
            .unwrap_or_else(|| default.to_string())
    }
    fn opt_bool(&self, key: &str) -> Option<bool> {
        let val = self.get(key)?;
        val.as_bool()
            .or_else(|| val.as_str().and_then(|s| s.parse::<bool>().ok()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecProgressEvent {
    pub tool_call_id: String,
    pub stream: ExecOutputStream,
    pub seq: u64,
    pub chunk: String,

    pub bytes_total: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ExecProgressTotals {
    emitted: std::sync::Arc<std::sync::atomic::AtomicU64>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl ExecProgressTotals {

    pub fn total_bytes(&self) -> u64 {
        self.emitted.load(std::sync::atomic::Ordering::Relaxed)
            + self.dropped.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.dropped.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecOutputStream {
    Stdout,
    Stderr,
}

impl ExecOutputStream {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

#[derive(Clone)]
pub struct ExecProgressSender {
    sink: std::sync::Arc<dyn Fn(ExecProgressEvent) -> bool + Send + Sync>,
    emitted_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    dropped_bytes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl ExecProgressSender {

    pub fn with_sink(sink: impl Fn(ExecProgressEvent) -> bool + Send + Sync + 'static) -> Self {
        Self {
            sink: std::sync::Arc::new(sink),
            emitted_bytes: Default::default(),
            dropped_bytes: Default::default(),
        }
    }

    pub fn try_send(&self, mut event: ExecProgressEvent) {
        let bytes = event.chunk.len() as u64;
        let emitted = self
            .emitted_bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed)
            + bytes;
        event.bytes_total = emitted
            + self
                .dropped_bytes
                .load(std::sync::atomic::Ordering::Relaxed);
        if !(self.sink)(event) {

            self.emitted_bytes
                .fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
            self.dropped_bytes
                .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.dropped_bytes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn totals(&self) -> ExecProgressTotals {
        ExecProgressTotals {
            emitted: self.emitted_bytes.clone(),
            dropped: self.dropped_bytes.clone(),
        }
    }
}

impl std::fmt::Debug for ExecProgressSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {

        f.debug_struct("ExecProgressSender")
            .field("dropped_bytes", &self.dropped_bytes())
            .finish_non_exhaustive()
    }
}

pub const EXEC_PROGRESS_CHANNEL_CAPACITY: usize = 256;

pub fn bounded_exec_progress_channel() -> (
    ExecProgressSender,
    std::sync::mpsc::Receiver<ExecProgressEvent>,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel(EXEC_PROGRESS_CHANNEL_CAPACITY);
    (
        ExecProgressSender::with_sink(move |event| tx.try_send(event).is_ok()),
        rx,
    )
}
pub use execution_contract::{
    ExecSessionId, SessionContentRef, SessionToolError, ToolCallOutcome, ToolCancellationReason,
    ToolInterruptionReason,
};
pub use tool_def::{ToolDef, ToolFunction};
pub use tool_mode::{
    CUSTOM, KNOWN_MODES, MINIMAL, MINIMAL_B, MINIMAL_C, MINIMAL_PREFIX, MINIMAL_TOOLS,
    MINIMAL_TOOLS_B, MINIMAL_TOOLS_C, PTC, PTC_TOOL_NAME, PTC_WRAPPED_TOOLS, STANDARD,
    STANDARD_DIRECT_TOOLS, is_known, is_minimal_family, is_ptc_wrapped, preset_tools,
};
pub use tool_payload::{ToolImage, ToolOutputPayload, ToolPayloadError};
