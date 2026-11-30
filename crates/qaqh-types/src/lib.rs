
#![cfg_attr(not(test), deny(unsafe_code))]

pub mod api_types;
pub mod code_delta;
pub mod config;
pub mod context_usage;
pub mod execution_contract;
pub mod image_store;
pub mod memory;
pub mod message;
pub mod provider;
pub mod session;
pub mod state;
pub mod tool_def;
pub mod tool_mode;
pub mod tool_payload;

pub mod arg;

pub mod platform;

pub mod policy;

pub use api_types::ProviderUsage;
pub use code_delta::CodeDeltaRecord;
pub use config::{
    ConfigStore, PersistentConfig, PersistentExecConfig, PersistentGoalsConfig,
    PersistentMcpConfig, PersistentMcpServerConfig, PersistentResourceGuardConfig,
    PersistentSandboxConfig,
};
pub use context_usage::{
    ContextUsage, clear_api_context_usage, current_api_context_usage, note_api_context_usage,
};
pub use execution_contract::{
    ExecSessionId, SessionContentRef, SessionToolError, ToolCallOutcome, ToolCancellationReason,
    ToolInterruptionReason,
};
pub use image_store::sha256_hex;
pub use message::{ContentBlock, FunctionCall, Message, ReasoningKind, ToolCall};
pub use provider::{
    ApplyPatchCustomGrammar, ApplyPatchInputFormat, CacheTokenField, CacheUsageSemantics,
    CredentialSource, EndpointCompat, ModelCapabilities, ModelSelection, ModelSelectionOptions,
    OpenRouterProviderRouting, ResponsesToolLayout, RetrySpec, SettingValue, ThinkingParamMode,
    UserSendMode, Wire,
};
pub use session::{SessionListEntry, SessionMeta, SessionRunStatus};
pub use state::DebugLevel;
pub use tool_def::{ToolDef, ToolFunction};
pub use tool_payload::{ToolImage, ToolOutputPayload, ToolPayloadError, ToolStatus};

pub use policy::{
    NetworkPolicy, PermissionDecision, PermissionLevel, PermissionRisk, SandboxBackend,
    SandboxSpec, ToolCategory,
};

pub use arg::{parse_arg, parse_arg_or, parse_opt};

pub use tool_mode::{
    CUSTOM, KNOWN_MODES, MINIMAL, MINIMAL_B, MINIMAL_C, MINIMAL_PREFIX, MINIMAL_TOOLS,
    MINIMAL_TOOLS_B, MINIMAL_TOOLS_C, STANDARD, is_known, is_minimal_family, preset_tools,
};

pub use platform::{QAQH_UA_VERSION, QAQH_USER_AGENT};
