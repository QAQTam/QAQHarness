use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("invalid OAuth App configuration: {0}")]
    InvalidConfig(String),
    #[error("web session missing required `user_session` cookie")]
    MissingUserSessionCookie,
    #[error("invalid credential payload: {0}")]
    InvalidPayload(String),
    #[error("credential encryption/decryption failed: {0}")]
    Crypto(String),
    #[error("credential store I/O failed: {0}")]
    StoreIo(String),
    #[error("OAuth HTTP request failed: {0}")]
    Http(String),
    #[error("OAuth protocol error ({code}): {description}")]
    OAuthProtocol { code: String, description: String },
    #[error("device flow cancelled by caller")]
    Cancelled,
    #[error("device flow timed out waiting for user authorization")]
    Expired,
    #[error("user denied OAuth authorization")]
    AccessDenied,
    #[error("CDP web login failed: {0}")]
    Cdp(String),
}
