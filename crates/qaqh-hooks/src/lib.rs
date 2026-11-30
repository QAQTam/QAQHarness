
pub mod config;
pub mod discovery;
pub mod dispatcher;
pub mod event;
pub mod matcher;
pub mod result;
pub mod runner;
pub mod trust;

pub use config::{FailurePolicy, HookEventsConfig, HookHandler, MatcherGroup};
pub use discovery::{Discovery, HookEntry, HookRegistry, HookSource};
pub use dispatcher::{Dispatch, HookRunNotice};
pub use event::{
    HookEventEnvelope, HookEventName, HookPayload, MAX_OUTPUT_SIZE, MAX_PAYLOAD_SIZE,
};
pub use result::{
    ObserveOutcome, PermissionOutcome, PostToolUseOutcome, PreToolUseOutcome, PromptOutcome,
    RunRecord, RunStatus, StopOutcome,
};
pub use runner::RunContext;
pub use trust::{project_hooks_digest, HookTrustStore};
