#![forbid(unsafe_code)]

pub mod client;
pub mod error;

pub use client::{DEFAULT_API_BASE_URL, GitHubApiClient, ViewerIdentity};
pub use error::ApiError;
