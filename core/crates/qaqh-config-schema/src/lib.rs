#![cfg_attr(not(test), deny(unsafe_code))]

pub mod acp;
pub mod error;
pub mod exec_log_path;
pub mod hooks;
pub mod image_store;
pub mod persistent;
pub mod platform;
pub mod policy;
pub mod profile;
pub mod provider;
pub mod resource_guard;

pub use acp::{AcpAgentConfig, AcpConfig};
pub use error::{ConfigError, ConfigResult};
pub use image_store::{sha256_bytes, sha256_hex, sha256_parts};
pub use persistent::{
    ConfigStore, PersistentAcpAgentConfig, PersistentAcpConfig, PersistentConfig,
    PersistentExecConfig, PersistentGoalsConfig, PersistentMcpConfig, PersistentMcpServerConfig,
    PersistentResourceGuardConfig, PersistentSandboxConfig,
};
pub use platform::{QAQH_UA_VERSION, QAQH_USER_AGENT};
pub use policy::{
    NetworkPolicy, PermissionDecision, PermissionLevel, PermissionRisk, SandboxBackend, SandboxSpec,
    ToolCategory,
};
pub use provider::{
    ApplyPatchCustomGrammar, ApplyPatchInputFormat, CacheTokenField, CacheUsageSemantics,
    CredentialSource, DeferredToolsMode, EndpointCompat, ModelCapabilities, ModelSelection,
    ModelSelectionOptions, OpenRouterProviderRouting, ProviderUsage, ResponsesToolLayout,
    RetrySpec, SettingValue, ThinkingParamMode, UserSendMode, Wire, resolve_deferred_tools_mode,
};
