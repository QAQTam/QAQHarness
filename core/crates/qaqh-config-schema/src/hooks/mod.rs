pub mod config;
pub mod event;
pub mod result;

pub use config::{FailurePolicy, HookEventsConfig, HookHandler, MatcherGroup};
pub use event::{
    HookEventEnvelope, HookEventName, HookPayload, MAX_OUTPUT_SIZE, MAX_PAYLOAD_SIZE,
};
pub use result::{
    ObserveOutcome, PermissionOutcome, PostToolUseOutcome, PreToolUseOutcome, PromptOutcome,
    RunRecord, RunStatus, StopOutcome,
};
