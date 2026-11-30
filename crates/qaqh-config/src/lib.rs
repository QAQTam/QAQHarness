#![cfg_attr(not(test), deny(unsafe_code))]

#[cfg(feature = "runtime")]
pub mod config;
#[cfg(feature = "runtime")]
pub mod dto;
pub mod error;
pub mod hooks;
#[cfg(feature = "runtime")]
pub mod mcp_import;
pub mod persistent;
pub mod profile;
pub mod resource_guard;
#[cfg(feature = "runtime")]
pub mod secrets;
#[cfg(feature = "runtime")]
pub mod watch;

#[cfg(feature = "runtime")]
pub use config::{Config, DEFAULT_CONTEXT_LENGTH};
pub use error::{ConfigError, ConfigResult};
pub use persistent::{
    ConfigStore, PersistentConfig, PersistentExecConfig, PersistentGoalsConfig,
    PersistentMcpConfig, PersistentMcpServerConfig, PersistentResourceGuardConfig,
    PersistentSandboxConfig,
};