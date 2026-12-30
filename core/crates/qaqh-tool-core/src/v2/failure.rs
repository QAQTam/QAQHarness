
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorStage {

    Registry,

    Policy,

    ArgsDecode,

    Permission,

    Sandbox,

    Scheduler,

    Execution,

    Timeout,

    Cancelled,

    Transport,

    Resource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolErrorCode(String);

impl ToolErrorCode {

    pub fn new(raw: &str) -> Self {
        Self::try_new(raw).expect("ToolErrorCode must be a valid snake_case atom")
    }

    pub fn try_new(raw: &str) -> Result<Self, String> {
        let valid = !raw.is_empty()
            && raw.len() <= 48
            && raw.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && raw
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(format!("invalid ToolErrorCode: {raw:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn field_violation() -> Self {
        Self::new("field_violation")
    }
    pub fn text_mismatch() -> Self {
        Self::new("text_mismatch")
    }
    pub fn path_outside_workspace() -> Self {
        Self::new("path_outside_workspace")
    }
    pub fn sandbox_blocked() -> Self {
        Self::new("sandbox_blocked")
    }
    pub fn policy_denied() -> Self {
        Self::new("policy_denied")
    }
    pub fn process_exited() -> Self {
        Self::new("process_exited")
    }
    pub fn skipped_after_prior_failure() -> Self {
        Self::new("skipped_after_prior_failure")
    }
    pub fn mcp_fault() -> Self {
        Self::new("mcp_fault")
    }
    pub fn blob_store_fault() -> Self {
        Self::new("blob_store_fault")
    }
    pub fn resource_missing() -> Self {
        Self::new("resource_missing")
    }

    pub fn resource_oom_killed() -> Self {
        Self::new("resource_oom_killed")
    }
    pub fn io_fault() -> Self {
        Self::new("io_fault")
    }
    pub fn timeout() -> Self {
        Self::new("timeout")
    }
    pub fn cancelled() -> Self {
        Self::new("cancelled")
    }
    pub fn registry_duplicate() -> Self {
        Self::new("registry_duplicate")
    }
}

impl std::fmt::Display for ToolErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpFaultKind {

    ServerUnknown,

    ToolUnknown,

    UpstreamError,

    Timeout,

    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorDetail {

    FieldViolation { field: String, reason: String },

    TextMismatch { path: String, reason: String },

    PathOutsideWorkspace { path: String },

    SandboxBlocked { reason: String },

    PolicyDenied { reason: String },

    ProcessExited { exit_code: i32 },

    SkippedAfterFailure { cause_call_id: String },

    McpFault {
        server: String,
        tool: String,
        kind: McpFaultKind,
    },

    BlobStoreFault { reason: String },

    ResourceMissing { path: String },

    IoFault { reason: String },

    ResourceOom {

        scope: String,

        peak_rss_bytes: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFailure {

    pub stage: ErrorStage,

    pub code: ToolErrorCode,

    pub retryable: bool,

    pub detail: ErrorDetail,

    pub recovery_hint: Option<String>,

    pub internal_cause_chain: Vec<String>,

    /// In-process pixels attached to a failed tool call (not projected to wire DTOs).
    #[serde(skip)]
    pub images: Vec<crate::ToolImage>,
}

impl ToolFailure {

    pub fn new(stage: ErrorStage, code: ToolErrorCode, detail: ErrorDetail) -> Self {
        Self {
            stage,
            code,
            retryable: false,
            detail,
            recovery_hint: None,
            internal_cause_chain: Vec::new(),
            images: Vec::new(),
        }
    }

    #[must_use]

    pub fn resource_oom(scope: &str, peak: Option<u64>, hint: &str) -> Self {
        Self::new(
            ErrorStage::Resource,
            ToolErrorCode::resource_oom_killed(),
            ErrorDetail::ResourceOom {
                scope: scope.to_owned(),
                peak_rss_bytes: peak,
            },
        )
        .as_retryable()
        .with_hint(hint)
    }

    pub fn as_retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.recovery_hint = Some(hint.into());
        self
    }

    #[must_use]
    pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
        self.internal_cause_chain.push(cause.into());
        self
    }

    #[must_use]
    pub fn with_images(mut self, images: Vec<crate::ToolImage>) -> Self {
        self.images = images;
        self
    }

    pub fn audit_text(&self) -> String {
        let mut text = format!(
            "stage={:?} code={} retryable={} detail={:?}",
            self.stage, self.code, self.retryable, self.detail
        );
        for cause in &self.internal_cause_chain {
            text.push_str(&format!("\n  caused by: {cause}"));
        }
        text
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelToolFailure {
    pub stage: ErrorStage,
    pub code: ToolErrorCode,
    pub retryable: bool,
    pub detail: ErrorDetail,
    pub recovery_hint: Option<String>,
}

impl ModelToolFailure {

    pub fn model_text(&self) -> String {
        let base = format!(
            "stage={:?} code={} retryable={} detail={:?}",
            self.stage, self.code, self.retryable, self.detail
        );
        match &self.recovery_hint {
            Some(hint) if !hint.is_empty() => format!("{base}\nHint: {hint}"),
            _ => base,
        }
    }
}

pub fn project_model_failure(failure: &ToolFailure) -> ModelToolFailure {
    ModelToolFailure {
        stage: failure.stage,
        code: failure.code.clone(),
        retryable: failure.retryable,
        detail: failure.detail.clone(),
        recovery_hint: failure.recovery_hint.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct V3ToolFailure {

    pub stage: String,

    pub code: String,

    pub retryable: bool,

    pub summary: String,

    pub recovery_hint: Option<String>,
}

fn stage_code(stage: ErrorStage) -> &'static str {
    match stage {
        ErrorStage::Registry => "registry",
        ErrorStage::Policy => "policy",
        ErrorStage::ArgsDecode => "args_decode",
        ErrorStage::Permission => "permission",
        ErrorStage::Sandbox => "sandbox",
        ErrorStage::Scheduler => "scheduler",
        ErrorStage::Execution => "execution",
        ErrorStage::Timeout => "timeout",
        ErrorStage::Cancelled => "cancelled",
        ErrorStage::Transport => "transport",
        ErrorStage::Resource => "resource",
    }
}

fn detail_summary(detail: &ErrorDetail) -> String {
    match detail {
        ErrorDetail::FieldViolation { field, reason } => {
            format!("field violation `{field}`: {reason}")
        }
        ErrorDetail::TextMismatch { path, reason } => {
            format!("text anchor mismatch at {path}: {reason}")
        }
        ErrorDetail::PathOutsideWorkspace { path } => format!("path outside workspace: {path}"),
        ErrorDetail::SandboxBlocked { reason } => format!("sandbox blocked: {reason}"),
        ErrorDetail::PolicyDenied { reason } => format!("denied by permission policy: {reason}"),
        ErrorDetail::ProcessExited { exit_code } => format!("process exited with code {exit_code}"),
        ErrorDetail::SkippedAfterFailure { cause_call_id } => {
            format!("skipped after failure of call {cause_call_id}")
        }
        ErrorDetail::McpFault {
            server,
            tool,
            kind,
        } => format!("mcp fault at {server}/{tool}: {kind:?}"),
        ErrorDetail::BlobStoreFault { reason } => format!("blob store fault: {reason}"),
        ErrorDetail::ResourceMissing { path } => format!("resource missing: {path}"),
        ErrorDetail::ResourceOom { scope, peak_rss_bytes } => {
            let peak = peak_rss_bytes
                .map(|bytes| format!(" (peak {:.2} GiB)", bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
                .unwrap_or_default();
            format!("process tree exceeded memory limit (scope={scope}){peak}")
        }
        ErrorDetail::IoFault { reason } => format!("io fault: {reason}"),
    }
}

pub fn project_v3_failure(failure: &ToolFailure) -> V3ToolFailure {
    let model = project_model_failure(failure);
    V3ToolFailure {
        stage: stage_code(model.stage).to_owned(),
        code: model.code.as_str().to_owned(),
        retryable: model.retryable,
        summary: detail_summary(&model.detail),
        recovery_hint: model.recovery_hint,
    }
}
