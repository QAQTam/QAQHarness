pub mod config;
#[cfg(feature = "runtime")]
pub mod discovery;
#[cfg(feature = "runtime")]
pub mod dispatcher;
pub mod event;
#[cfg(feature = "runtime")]
pub mod matcher;
pub mod result;
#[cfg(feature = "runtime")]
pub mod runner;
#[cfg(feature = "runtime")]
pub mod trust;

pub use config::{FailurePolicy, HookEventsConfig, HookHandler, MatcherGroup};
#[cfg(feature = "runtime")]
pub use discovery::{Discovery, HookEntry, HookRegistry, HookSource};
#[cfg(feature = "runtime")]
pub use dispatcher::{Dispatch, HookRunNotice};
pub use event::{
    HookEventEnvelope, HookEventName, HookPayload, MAX_OUTPUT_SIZE, MAX_PAYLOAD_SIZE,
};
pub use result::{
    ObserveOutcome, PermissionOutcome, PostToolUseOutcome, PreToolUseOutcome, PromptOutcome,
    RunRecord, RunStatus, StopOutcome,
};
#[cfg(feature = "runtime")]
pub use runner::RunContext;
#[cfg(feature = "runtime")]
pub use trust::{project_hooks_digest, HookTrustStore};