
#![cfg_attr(not(test), forbid(unsafe_code))]
#![warn(missing_docs)]

pub mod service;

pub mod account;
pub mod auth;
pub mod client;
pub mod envelope;
pub mod error;
pub mod global;
pub mod http;
pub mod loopback;
pub mod manager;
pub mod pkce;
pub mod protocol;
pub mod store;
pub mod web_tools;

#[cfg(test)]
mod e2e_tests;

pub use account::{AccountProfile, Bonus, Summary, TotalCost, Wallet};
pub use auth::{AuthExchangeBody, AuthInit, AuthInitBody, AuthSession, DeviceInfo};
pub use client::{DsClient, DsClientConfig, is_known_inference_origin};
pub use error::{DsCode, DsError};
pub use global::{install_default, install_manager, manager};
pub use http::{Http, HttpResponse};
pub use loopback::CallbackListener;
pub use manager::{DsAccountManager, FlowState, SignInStart};
pub use pkce::Pkce;
pub use protocol::{ClientIdentity, ClientPlatform, Locale, PLATFORM_ORIGIN};
pub use store::{AccountStore, StoredAccount};
pub use web_tools::{FetchedPage, WebSearchHit, WebSearchRequest};

pub mod methods {

    pub const STATUS: &str = "dsaccount.status";

    pub const BALANCE: &str = "dsaccount.balance";

    pub const BONUSES: &str = "dsaccount.bonuses";

    pub const SIGN_IN_START: &str = "dsaccount.sign_in.start";

    pub const SIGN_IN_STATUS: &str = "dsaccount.sign_in.status";

    pub const SIGN_IN_CANCEL: &str = "dsaccount.sign_in.cancel";

    pub const SIGN_OUT: &str = "dsaccount.sign_out";

    pub const ACK_BONUS: &str = "dsaccount.bonus.ack";

    pub const MODELS: &str = "dsaccount.models";

    pub const VERIFY: &str = "dsaccount.verify";

    pub const ALL: &[&str] = &[
        STATUS,
        BALANCE,
        BONUSES,
        SIGN_IN_START,
        SIGN_IN_STATUS,
        SIGN_IN_CANCEL,
        SIGN_OUT,
        ACK_BONUS,
        MODELS,
        VERIFY,
    ];
}
