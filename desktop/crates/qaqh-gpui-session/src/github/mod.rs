//! GitHub 行内胶囊、悬停富卡片与工作区实时脉搏抽屉（消费顶层共享库 `qaqh-github`，统一凭据根 `~/.qaqh/github/credentials.enc`）。

pub mod account;
pub mod account_view;
mod ansi_log;
pub mod cache;
pub mod card;
pub mod drawer;
pub mod live_tail;
mod markdown_body;
mod navigate;
pub mod page;
pub mod parser;
pub mod pulse;
pub mod pulse_cache;
mod pulse_detail;
mod pulse_map;
pub mod repo_data;
mod repo_fetch;
mod repo_issues_tab;
mod repo_releases_tab;
mod repo_tabs;
pub mod runner;
pub mod tracker;
pub mod types;
pub mod workbench_view;

pub use account::{
    CloneDraft, CloneRequestParams, GitHubAccountStore, PendingCloneChallenge,
    consume_auto_open_for_clone, matching_workspace,
};
pub use account_view::{AccountPageHooks, render_account_page};
pub use qaqh_github::types::{RepoListAffiliation, RepoListItem};
pub use cache::{request_on_hover, snapshot};
pub use card::render_github_pill;
pub use parser::parse_url;
pub use pulse_cache::{GitHubStatusIndicator, PulseMode};
pub use repo_data::GitHubWorkbenchTab;
pub use runner::GhAuthStatus;
pub use tracker::GitHubSessionState;
pub use workbench_view::GitHubWorkbenchView;
pub use types::{
    ActionConclusion, ActionRunMeta, ActionRunStatus, CommitMeta, GitHubCardData, GitHubKind,
    GitHubRef, GitHubTarget, IssueStateReason, PullIssueMeta, PullIssueState, ReleaseMeta,
};
