
pub mod capture;
pub mod manager;

pub mod resource_guard;
#[cfg(windows)]
pub mod resource_guard_windows;
mod tool;
mod types;

pub use manager::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll,
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, ExecSessionView, StopResult,
};

pub use tool::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};

#[cfg(test)]
pub(crate) use tool::ShellName;
