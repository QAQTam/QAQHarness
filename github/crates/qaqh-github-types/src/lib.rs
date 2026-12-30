#![forbid(unsafe_code)]

pub mod domain;
pub mod slug;
pub mod url_ref;
pub mod workbench;

pub use domain::{
    AuthCapabilities, AuthSnapshot, BackscrollLine, CheckSummary, DecodedChannelToken,
    DegradationNotice, JobSummary, LiveEvent, MergeBoxSummary, PullState, PullSummary,
    ReleaseSummary, RepoSummary, ReviewDecision, RunConclusion, RunStatus, StepSummary,
    WorkflowRunSummary, parse_run_conclusion, parse_run_status, strip_ansi_csi,
};
pub use slug::{RepoSlug, SlugError, validate_full_commit_sha, validate_git_branch, validate_git_sha};
pub use url_ref::{GitHubKind, GitHubRef, GitHubTarget, parse_github_url};
pub use workbench::{
    IssueComment, IssueDetail, IssueFilter, IssueLabel, IssueState, IssueSummary, PullDetail,
    PullFile, PullFilter, PullListItem, PullReview, ReleaseAsset, ReleaseDetail,
    RepoListAffiliation, RepoListFilter, RepoListItem, ReviewState, parse_review_state,
};
