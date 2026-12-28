//! GitHub 悬停预览强类型契约：按对象类型建模，避免扁平 Option 堆砌。

use std::time::Duration;

pub const TTL_ACTION_ACTIVE: Duration = Duration::from_secs(15);
pub const TTL_OPEN_ITEM: Duration = Duration::from_secs(45);
pub const TTL_TERMINAL: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GitHubKind {
    Pull,
    Issue,
    ActionRun,
    Commit,
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitHubTarget {
    Number(u64),
    ActionRun { run_id: u64, job_id: Option<u64> },
    Commit(String),
    ReleaseTag(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRef {
    pub kind: GitHubKind,
    pub owner: String,
    pub repo: String,
    pub target: GitHubTarget,
    pub url: String,
}

impl GitHubRef {
    pub fn short_label(&self) -> String {
        match &self.target {
            GitHubTarget::Number(n) => format!("{}#{n}", self.repo),
            GitHubTarget::ActionRun {
                run_id,
                job_id: Some(job_id),
            } => {
                format!("{} run #{run_id}/{job_id}", self.repo)
            }
            GitHubTarget::ActionRun {
                run_id,
                job_id: None,
            } => {
                format!("{} run #{run_id}", self.repo)
            }
            GitHubTarget::Commit(sha) => {
                let short: String = sha.chars().take(7).collect();
                format!("{}@{short}", self.repo)
            }
            GitHubTarget::ReleaseTag(tag) => format!("{} {tag}", self.repo),
        }
    }

    pub fn full_label(&self) -> String {
        match &self.target {
            GitHubTarget::Number(n) => format!("{}/{}#{n}", self.owner, self.repo),
            GitHubTarget::ActionRun {
                run_id,
                job_id: Some(job_id),
            } => {
                format!("{}/{} · run {run_id} / job {job_id}", self.owner, self.repo)
            }
            GitHubTarget::ActionRun {
                run_id,
                job_id: None,
            } => {
                format!("{}/{} · run {run_id}", self.owner, self.repo)
            }
            GitHubTarget::Commit(sha) => {
                let short: String = sha.chars().take(7).collect();
                format!("{}/{}@{short}", self.owner, self.repo)
            }
            GitHubTarget::ReleaseTag(tag) => format!("{}/{} · {tag}", self.owner, self.repo),
        }
    }

    pub fn dom_id_seed(&self) -> String {
        match &self.target {
            GitHubTarget::Number(n) => format!("{:?}-{}-{}-{n}", self.kind, self.owner, self.repo),
            GitHubTarget::ActionRun { run_id, job_id } => {
                let job = job_id.map_or(0, |id| id);
                format!("run-{}-{}-{run_id}-{job}", self.owner, self.repo)
            }
            GitHubTarget::Commit(sha) => {
                let short: String = sha.chars().take(12).collect();
                format!("commit-{}-{}-{short}", self.owner, self.repo)
            }
            GitHubTarget::ReleaseTag(tag) => {
                format!("release-{}-{}-{tag}", self.owner, self.repo)
            }
        }
    }

    pub fn numeric_hint(&self) -> usize {
        match &self.target {
            GitHubTarget::Number(n) => *n as usize,
            GitHubTarget::ActionRun { run_id, job_id } => {
                (*run_id as usize) ^ (job_id.unwrap_or(0) as usize)
            }
            GitHubTarget::Commit(sha) => sha
                .bytes()
                .fold(0usize, |acc, b| acc.wrapping_mul(31) ^ (b as usize)),
            GitHubTarget::ReleaseTag(tag) => tag
                .bytes()
                .fold(0usize, |acc, b| acc.wrapping_mul(31) ^ (b as usize)),
        }
    }

    pub fn cache_key(&self) -> GitHubCacheKey {
        let target_key = match &self.target {
            GitHubTarget::Number(n) => format!("n:{n}"),
            GitHubTarget::ActionRun {
                run_id,
                job_id: Some(job_id),
            } => {
                format!("r:{run_id}:j:{job_id}")
            }
            GitHubTarget::ActionRun {
                run_id,
                job_id: None,
            } => format!("r:{run_id}"),
            GitHubTarget::Commit(sha) => format!("c:{}", sha.to_ascii_lowercase()),
            GitHubTarget::ReleaseTag(tag) => format!("t:{tag}"),
        };
        GitHubCacheKey {
            kind: self.kind,
            owner: self.owner.to_ascii_lowercase(),
            repo: self.repo.to_ascii_lowercase(),
            target_key,
        }
    }

    pub fn api_endpoint(&self) -> String {
        match (&self.kind, &self.target) {
            (GitHubKind::Pull, GitHubTarget::Number(n)) => {
                format!("repos/{}/{}/pulls/{n}", self.owner, self.repo)
            }
            (GitHubKind::Issue, GitHubTarget::Number(n)) => {
                format!("repos/{}/{}/issues/{n}", self.owner, self.repo)
            }
            (GitHubKind::ActionRun, GitHubTarget::ActionRun { run_id, .. }) => {
                format!("repos/{}/{}/actions/runs/{run_id}", self.owner, self.repo)
            }
            (GitHubKind::Commit, GitHubTarget::Commit(sha)) => {
                format!("repos/{}/{}/commits/{sha}", self.owner, self.repo)
            }
            (GitHubKind::Release, GitHubTarget::ReleaseTag(tag)) => {
                let encoded = crate::github::parser::encode_tag_segment(tag);
                format!("repos/{}/{}/releases/tags/{encoded}", self.owner, self.repo)
            }
            _ => unreachable!("GitHubRef kind/target invariant"),
        }
    }

    pub fn job_api_endpoint(&self) -> Option<String> {
        match &self.target {
            GitHubTarget::ActionRun {
                job_id: Some(job_id),
                ..
            } => Some(format!(
                "repos/{}/{}/actions/jobs/{job_id}",
                self.owner, self.repo
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GitHubCacheKey {
    kind: GitHubKind,
    owner: String,
    repo: String,
    target_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullIssueState {
    Open,
    Merged,
    Closed,
    Draft,
}

impl PullIssueState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
            Self::Draft => "Draft",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueStateReason {
    Completed,
    NotPlanned,
    Reopened,
    Duplicate,
    Other,
}

impl IssueStateReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::NotPlanned => "Not planned",
            Self::Reopened => "Reopened",
            Self::Duplicate => "Duplicate",
            Self::Other => "Closed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PullIssueMeta {
    pub reference: GitHubRef,
    pub state: PullIssueState,
    pub state_reason: Option<IssueStateReason>,
    pub title: String,
    pub branch: Option<(String, String)>,
    pub author: Option<String>,
    pub labels: Vec<String>,
    pub comments: Option<u64>,
    pub summary: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionRunStatus {
    Queued,
    InProgress,
    Completed,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionConclusion {
    Success,
    Failure,
    Cancelled,
    Skipped,
    TimedOut,
    ActionRequired,
    Neutral,
    Other,
}

pub fn run_badge(status: ActionRunStatus, conclusion: Option<ActionConclusion>) -> &'static str {
    match (status, conclusion) {
        (ActionRunStatus::Queued, _) => "Queued",
        (ActionRunStatus::InProgress, _) => "Running",
        (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => "Success",
        (ActionRunStatus::Completed, Some(ActionConclusion::Failure)) => "Failure",
        (ActionRunStatus::Completed, Some(ActionConclusion::Cancelled)) => "Cancelled",
        (ActionRunStatus::Completed, Some(ActionConclusion::Skipped)) => "Skipped",
        (ActionRunStatus::Completed, Some(ActionConclusion::TimedOut)) => "Timed out",
        (ActionRunStatus::Completed, Some(ActionConclusion::ActionRequired)) => "Action req",
        (ActionRunStatus::Completed, Some(ActionConclusion::Neutral)) => "Neutral",
        _ => "Unknown",
    }
}

impl ActionRunMeta {
    pub fn badge_label(&self) -> &'static str {
        run_badge(self.status, self.conclusion)
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            ActionRunStatus::Queued | ActionRunStatus::InProgress
        )
    }
}

#[derive(Clone, Debug)]
pub struct ActionRunMeta {
    pub reference: GitHubRef,
    pub workflow_name: String,
    pub display_title: String,
    pub run_number: Option<u64>,
    pub status: ActionRunStatus,
    pub conclusion: Option<ActionConclusion>,
    pub branch: Option<String>,
    pub head_sha_short: Option<String>,
    pub event: Option<String>,
    pub actor: Option<String>,
    pub duration_secs: Option<u64>,
    pub job_name: Option<String>,
    pub failed_step: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CommitMeta {
    pub reference: GitHubRef,
    pub short_sha: String,
    pub subject: String,
    pub author: Option<String>,
    pub committed_at: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub files_changed: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct ReleaseMeta {
    pub reference: GitHubRef,
    pub tag_name: String,
    pub title: String,
    pub is_draft: bool,
    pub is_prerelease: bool,
    pub author: Option<String>,
    pub published_at: Option<String>,
    pub summary: Option<String>,
}

impl ReleaseMeta {
    pub fn badge_label(&self) -> &'static str {
        if self.is_draft {
            "Draft"
        } else if self.is_prerelease {
            "Pre-release"
        } else {
            "Release"
        }
    }
}

#[derive(Clone, Debug)]
pub enum GitHubCardData {
    PullOrIssue(PullIssueMeta),
    ActionRun(ActionRunMeta),
    Commit(CommitMeta),
    Release(ReleaseMeta),
}

impl GitHubCardData {
    pub fn reference(&self) -> &GitHubRef {
        match self {
            Self::PullOrIssue(m) => &m.reference,
            Self::ActionRun(m) => &m.reference,
            Self::Commit(m) => &m.reference,
            Self::Release(m) => &m.reference,
        }
    }

    pub fn cache_ttl(&self) -> Duration {
        match self {
            Self::ActionRun(run) if run.is_active() => TTL_ACTION_ACTIVE,
            Self::ActionRun(_) => TTL_TERMINAL,
            Self::PullOrIssue(item)
                if matches!(item.state, PullIssueState::Open | PullIssueState::Draft) =>
            {
                TTL_OPEN_ITEM
            }
            Self::PullOrIssue(_) | Self::Commit(_) | Self::Release(_) => TTL_TERMINAL,
        }
    }
}
