
#[derive(Debug, Clone, PartialEq)]
pub struct HookRefusal {

    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreToolUseOutcome {
    pub denial: Option<HookRefusal>,

    pub ask_reason: Option<String>,

    pub updated_input: Option<serde_json::Value>,

    pub additional_context: Vec<String>,

    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PermissionOutcome {

    pub decision: Option<bool>,

    pub denial_reason: Option<String>,
    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptOutcome {

    pub block: Option<HookRefusal>,

    pub additional_context: Vec<String>,
    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopOutcome {

    pub block: Option<HookRefusal>,

    pub additional_context: Vec<String>,
    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostToolUseOutcome {

    pub additional_context: Vec<String>,

    pub block_reasons: Vec<String>,

    pub output_replacement: Option<String>,
    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObserveOutcome {
    pub runs: Vec<RunRecord>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunRecord {
    pub hook_name: String,
    pub status: RunStatus,

    pub summary: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Completed,
    Failed,
    TimedOut,
    SkippedUntrusted,
    SkippedDisabled,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::SkippedUntrusted => "skipped_untrusted",
            Self::SkippedDisabled => "skipped_disabled",
        }
    }
}
