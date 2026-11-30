
#![cfg_attr(not(test), forbid(unsafe_code))]

pub mod agent;
pub mod domain;
pub mod exec;
pub mod ids;
pub mod tool_catalog;
pub mod tool_mode;

pub use agent::{
    AgentPath, AgentPathError, InterAgentActor, InterAgentEnvelope, SubagentSpawnConfig,
    SubagentTerminalKind, SubagentTerminalNotification, SubagentView,
};
pub use domain::{
    ActorKind, ActivityState, AssistantBlockKind, ContentRef, CredentialSource, ExecOutputSource,
    GitFileStatus, GitSnapshot, GoalStatus, HookRunStatus, InputKind, InputPurpose,
    InteractionEndStatus, ModelSelection, ModelSelectionOptions, OpenRouterProviderRouting,
    PermissionDecisionKind,
    PermissionGrantScope, ProviderFinish, SessionMetadataPatch, SettingOverride, TitleSource,
    TodoItemView, TodoListSnapshot, TodoStatus, TurnPhase, TurnTerminal, UsageInfo,
    WidgetContext, WidgetRef,
    Wire, WorktreeBindingView, WorktreeView,
};
pub use exec::{ExecSessionState, ExecStopReason};
pub use ids::{
    BlockId, ContentHash, ExecSessionId, IdError, InputId, InteractionId, SessionId, ToolCallId,
    TurnId, WorkspaceId,
};
pub use tool_catalog::{
    JsonText, ToolAvailability, ToolCapabilityConstraints, ToolCatalog, ToolCatalogEntry,
    ToolConcurrency, ToolGroup, ToolOrigin, ToolRiskLevel, ToolUnavailableReason,
};
pub use tool_mode::{ToolMode, ToolModeError};
