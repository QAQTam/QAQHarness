use qaqh_github_api::ApiError;
use qaqh_github_auth::AuthError;
use qaqh_github_live::LiveError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("OAuth App login required for this operation")]
    OAuthRequired,
    #[error("OAuth token expired and could not be refreshed; sign in again")]
    OAuthExpired,
    #[error("GitHub web login session required for live CI features")]
    WebSessionRequired,
    #[error("OAuth App client_id is not configured")]
    OAuthAppNotConfigured,
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error(transparent)]
    Live(#[from] LiveError),
}
