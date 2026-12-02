
#![cfg_attr(not(test), forbid(unsafe_code))]

pub mod service;

mod error;
mod global;
mod host_id;
mod http;
mod identity;
mod loopback;
mod manager;
mod models;
mod oauth;
mod protocol;
mod store;

#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod fixture;

pub use error::{SiwcCode, SiwcError, classify_provider_error};
pub use global::{install_manager, manager};
pub use host_id::validate_host_id;
pub use identity::Identity;
pub use manager::{FlowState, SignInOptions, SignInStart, SiwcConfig, SiwcManager};
pub use models::ModelInfo;
pub use protocol::{API_BASE, Discovery, ISSUER, SCOPES, SHARING_SCOPE, USAGE_URL};
pub use store::ProfileStatus;

pub mod methods {
    pub const STATUS: &str = "siwc.status";
    pub const PROFILES: &str = "siwc.profiles";
    pub const MODELS: &str = "siwc.models";
    pub const SIGN_IN_START: &str = "siwc.sign_in.start";
    pub const SIGN_IN_STATUS: &str = "siwc.sign_in.status";
    pub const SIGN_IN_CANCEL: &str = "siwc.sign_in.cancel";
    pub const PROFILE_SELECT: &str = "siwc.profile.select";
    pub const SIGN_OUT: &str = "siwc.sign_out";

    pub const ALL: &[&str] = &[
        STATUS,
        PROFILES,
        MODELS,
        SIGN_IN_START,
        SIGN_IN_STATUS,
        SIGN_IN_CANCEL,
        PROFILE_SELECT,
        SIGN_OUT,
    ];
}
