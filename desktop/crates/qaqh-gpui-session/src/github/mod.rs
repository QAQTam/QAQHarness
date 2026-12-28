//! GitHub 行内胶囊与悬停富卡片（纯前端只读增强，不入 `core/`）。
//! 覆盖 PR / Issue / Actions Run & Job / Commit / Release，遵守严格路径校验与输出上限。

pub mod cache;
pub mod card;
pub mod discovery;
pub mod page;
pub mod panel;
pub mod parser;
pub mod pulse;
pub mod runner;
pub mod tracker;
pub mod types;

pub use cache::{is_due, request_fetch, request_on_hover, snapshot};
pub use card::render_github_pill;
pub use parser::parse_url;
pub use runner::GhAuthStatus;
pub use tracker::GitHubSessionState;
pub use types::{
    ActionConclusion, ActionRunMeta, ActionRunStatus, CommitMeta, GitHubCardData, GitHubKind,
    GitHubRef, GitHubTarget, IssueStateReason, PullIssueMeta, PullIssueState, ReleaseMeta,
};
