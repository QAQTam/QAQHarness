use serde::{Deserialize, Serialize};

use crate::slug::RepoSlug;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthCapabilities {
    pub has_oauth_token: bool,
    pub has_web_session: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSnapshot {
    pub login: Option<String>,
    pub scopes: Vec<String>,
    pub capabilities: AuthCapabilities,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatus {
    Queued,
    InProgress,
    Completed,
    Waiting,
    Pending,
    Requested,
    Unknown,
}

impl RunStatus {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::InProgress | Self::Waiting | Self::Pending | Self::Requested
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunConclusion {
    Success,
    Failure,
    Cancelled,
    Skipped,
    TimedOut,
    ActionRequired,
    Neutral,
    Stale,
    StartupFailure,
    Unknown,
}

/// Normalizes both REST (`in_progress`) and web (`WORKFLOW_RUN_STATUS_IN_PROGRESS`) enums.
pub fn parse_run_status(raw: &str) -> RunStatus {
    let normalized = raw.trim().to_ascii_uppercase();
    let stripped = normalized
        .strip_prefix("WORKFLOW_RUN_STATUS_")
        .unwrap_or(&normalized);
    match stripped {
        "QUEUED" => RunStatus::Queued,
        "IN_PROGRESS" => RunStatus::InProgress,
        "COMPLETED" => RunStatus::Completed,
        "WAITING" => RunStatus::Waiting,
        "PENDING" => RunStatus::Pending,
        "REQUESTED" => RunStatus::Requested,
        _ => RunStatus::Unknown,
    }
}

/// Normalizes both REST (`failure`) and web (`WORKFLOW_RUN_CONCLUSION_FAILURE`) enums.
pub fn parse_run_conclusion(raw: &str) -> RunConclusion {
    let normalized = raw.trim().to_ascii_uppercase();
    let stripped = normalized
        .strip_prefix("WORKFLOW_RUN_CONCLUSION_")
        .unwrap_or(&normalized);
    match stripped {
        "SUCCESS" => RunConclusion::Success,
        "FAILURE" | "ERROR" => RunConclusion::Failure,
        "CANCELLED" | "CANCELED" => RunConclusion::Cancelled,
        "SKIPPED" => RunConclusion::Skipped,
        "TIMED_OUT" => RunConclusion::TimedOut,
        "ACTION_REQUIRED" => RunConclusion::ActionRequired,
        "NEUTRAL" => RunConclusion::Neutral,
        "STALE" => RunConclusion::Stale,
        "STARTUP_FAILURE" => RunConclusion::StartupFailure,
        _ => RunConclusion::Unknown,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSummary {
    pub slug: RepoSlug,
    pub html_url: String,
    pub default_branch: Option<String>,
    pub private: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullSummary {
    pub number: u64,
    pub title: String,
    pub state: PullState,
    pub head_ref: String,
    pub base_ref: String,
    pub head_sha: Option<String>,
    pub html_url: String,
    pub author: Option<String>,
    pub review: Option<ReviewDecision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSummary {
    pub display_name: String,
    pub state_label: String,
    pub status: RunStatus,
    pub conclusion: Option<RunConclusion>,
    pub is_required: Option<bool>,
    pub check_run_id: Option<u64>,
    pub run_id: Option<u64>,
    pub target_url: Option<String>,
    pub duration_secs: Option<u64>,
    pub additional_context: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRunSummary {
    pub id: u64,
    pub run_number: Option<u64>,
    pub workflow_name: String,
    pub display_title: String,
    pub status: RunStatus,
    pub conclusion: Option<RunConclusion>,
    pub head_branch: Option<String>,
    pub head_sha: Option<String>,
    pub actor: Option<String>,
    pub html_url: String,
    pub alive_channel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSummary {
    pub id: Option<String>,
    pub number: u64,
    pub name: String,
    pub status: RunStatus,
    pub conclusion: Option<RunConclusion>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub log_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSummary {
    pub id: u64,
    pub name: String,
    pub status: RunStatus,
    pub conclusion: Option<RunConclusion>,
    pub html_url: Option<String>,
    pub steps: Vec<StepSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSummary {
    pub tag_name: String,
    pub name: String,
    pub html_url: String,
    pub draft: bool,
    pub prerelease: bool,
    pub author: Option<String>,
    pub published_at: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeBoxSummary {
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    pub is_draft: bool,
    pub is_in_merge_queue: bool,
    pub alive_channels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackscrollLine {
    pub id: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedChannelToken {
    pub name: String,
    pub issued_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DegradationNotice {
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveEvent {
    StepsUpdated(Vec<StepSummary>),
    BackscrollLines {
        step_number: u64,
        step_name: String,
        lines: Vec<BackscrollLine>,
    },
    AliveMessage {
        channel: String,
        offset: Option<String>,
        reason: Option<String>,
        status: Option<RunStatus>,
        conclusion: Option<RunConclusion>,
    },
    Degraded(DegradationNotice),
    Done,
}

/// Strips ANSI CSI SGR sequences (`ESC [ ... m`) without slicing arbitrary UTF-8 byte offsets.
pub fn strip_ansi_csi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek().copied() == Some('[') {
            let _ = chars.next();
            for seq in chars.by_ref() {
                if seq.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_rest_and_web_status_and_conclusion_enums() {
        assert_eq!(
            parse_run_status("WORKFLOW_RUN_STATUS_IN_PROGRESS"),
            RunStatus::InProgress
        );
        assert_eq!(parse_run_status("queued"), RunStatus::Queued);
        assert_eq!(
            parse_run_conclusion("WORKFLOW_RUN_CONCLUSION_SUCCESS"),
            RunConclusion::Success
        );
        assert_eq!(parse_run_conclusion("timed_out"), RunConclusion::TimedOut);
    }

    #[test]
    fn strips_ansi_escape_sequences_safely_with_unicode() {
        let raw = "\x1b[32m[progress]\x1b[0m 编译 536/620  \r\n";
        assert_eq!(strip_ansi_csi(raw), "[progress] 编译 536/620");
    }
}
