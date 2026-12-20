#![cfg_attr(not(test), deny(unsafe_code))]

pub mod acp;
#[cfg(feature = "runtime")]
pub mod config;
#[cfg(feature = "runtime")]
pub mod dto;
pub mod error;
pub mod hooks;
pub mod image_store;
#[cfg(feature = "runtime")]
pub mod mcp_import;
pub mod persistent;
pub mod platform;
pub mod policy;
pub mod profile;
pub mod provider;
pub mod resource_guard;
#[cfg(feature = "runtime")]
pub mod secrets;
#[cfg(feature = "runtime")]
pub mod watch;

#[cfg(feature = "runtime")]
pub use config::{Config, DEFAULT_CONTEXT_LENGTH};
pub use acp::{AcpAgentConfig, AcpConfig};
pub use error::{ConfigError, ConfigResult};
pub use persistent::{
    ConfigStore, PersistentAcpAgentConfig, PersistentAcpConfig, PersistentConfig,
    PersistentExecConfig, PersistentGoalsConfig, PersistentMcpConfig, PersistentMcpServerConfig,
    PersistentResourceGuardConfig, PersistentSandboxConfig,
};
pub use image_store::{sha256_bytes, sha256_hex, sha256_parts};
pub use platform::{QAQH_UA_VERSION, QAQH_USER_AGENT};
pub use policy::{
    NetworkPolicy, PermissionDecision, PermissionLevel, PermissionRisk, SandboxBackend, SandboxSpec,
    ToolCategory,
};
pub use provider::{
    ApplyPatchCustomGrammar, ApplyPatchInputFormat, CacheTokenField, CacheUsageSemantics,
    CredentialSource, EndpointCompat, ModelCapabilities, ModelSelection, ModelSelectionOptions,
    OpenRouterProviderRouting, ProviderUsage, ResponsesToolLayout, RetrySpec, SettingValue,
    ThinkingParamMode, UserSendMode, Wire,
};
