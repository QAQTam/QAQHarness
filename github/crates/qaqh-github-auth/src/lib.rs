#![cfg_attr(not(windows), forbid(unsafe_code))]

pub mod cdp_login;
pub mod credential;
pub mod device_flow;
pub mod error;
pub mod store;

pub use cdp_login::{
    CdpLoginConfig, DEFAULT_GITHUB_LOGIN_URL, capture_github_web_session_via_cdp,
    discover_chromium_binary,
};

pub use credential::{
    DEFAULT_WEB_USER_AGENT, OAuthToken, StoredCredentials, WebCookie, WebSession,
};
pub use device_flow::{
    DeviceCodeResponse, DeviceFlowClient, DevicePollOutcome, OAuthAppConfig,
    QAQH_GITHUB_OAUTH_CLIENT_ID,
};
pub use error::AuthError;
pub use store::{
    CredentialStore, FileCredentialStore, MemoryCredentialStore, default_credentials_path,
    default_qaqh_data_dir,
};
