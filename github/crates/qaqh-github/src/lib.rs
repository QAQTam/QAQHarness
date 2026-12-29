#![forbid(unsafe_code)]

pub mod client;
pub mod error;

pub use client::{ChecksReport, DataSource, GitHubClient, GitHubClientConfig};
pub use error::GitHubError;
pub use qaqh_github_api as api;
pub use qaqh_github_auth as auth;
pub use qaqh_github_live as live;
pub use qaqh_github_types as types;
