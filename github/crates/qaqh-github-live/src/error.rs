use thiserror::Error;

#[derive(Debug, Error)]
pub enum LiveError {
    #[error("github.com web session expired or rejected (requires re-login)")]
    SessionExpired,
    #[error("github.com web contract drift detected: {0}")]
    ContractDrift(String),
    #[error("github.com web route not found: {0}")]
    NotFound(String),
    #[error("github.com web rate or abuse limit triggered")]
    RateLimited,
    #[error("invalid live client input: {0}")]
    InvalidInput(String),
    #[error("web response exceeded size cap ({limit_bytes} bytes)")]
    ResponseTooLarge { limit_bytes: usize },
    #[error("too many redirects while following log URL")]
    RedirectLimit,
    #[error("web HTTP transport error: {0}")]
    Http(String),
    #[error("alive WebSocket error: {0}")]
    WebSocket(String),
    #[error("web payload decode error: {0}")]
    Decode(String),
}

impl LiveError {
    /// Whether callers should gracefully degrade from live web mode to official OAuth REST API.
    pub fn should_degrade_to_rest(&self) -> bool {
        matches!(
            self,
            Self::SessionExpired | Self::ContractDrift(_) | Self::RateLimited | Self::WebSocket(_)
        )
    }
}
