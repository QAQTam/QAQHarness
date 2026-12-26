pub mod discovery;
pub mod dispatcher;
pub mod matcher;
pub mod runner;
pub mod trust;

pub use discovery::{Discovery, HookEntry, HookRegistry, HookSource};
pub use dispatcher::{Dispatch, HookRunNotice};
pub use runner::RunContext;
pub use trust::{project_hooks_digest, HookTrustStore};
