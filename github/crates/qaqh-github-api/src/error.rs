use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("GitHub OAuth token rejected (401 Unauthorized)")]
    Unauthorized,
    #[error("GitHub API rate limit exceeded (remaining={remaining}, reset_unix={reset_unix:?})")]
    RateLimited {
        remaining: u64,
        reset_unix: Option<i64>,
    },
    #[error("GitHub API forbidden: {0}")]
    Forbidden(String),
    #[error("GitHub resource not found: {0}")]
    NotFound(String),
    #[error("invalid API request input: {0}")]
    InvalidInput(String),
    #[error("GitHub API response exceeded size cap ({limit_bytes} bytes)")]
    ResponseTooLarge { limit_bytes: usize },
    #[error("too many redirects while downloading log artifact")]
    RedirectLimit,
    #[error("GitHub API HTTP error: {0}")]
    Http(String),
    #[error("GitHub API decode error: {0}")]
    Decode(String),
}
