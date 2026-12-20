
pub mod capture;
#[cfg(not(windows))]
mod input;
pub mod manager;
#[cfg(windows)]
pub(crate) mod mxc_session;
mod pid_wait;

pub mod resource_guard;
#[cfg(windows)]
pub mod resource_guard_windows;
mod tool;
mod types;
mod support;

pub use manager::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll,
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, ExecSessionView, StopResult,
};

pub use tool::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};

#[cfg(test)]
pub(crate) use tool::ShellName;

#[cfg(all(test, windows))]
mod mxc_tests;
