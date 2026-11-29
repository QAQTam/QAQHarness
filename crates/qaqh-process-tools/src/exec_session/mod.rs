//! 会话级 exec 生命周期内核。

pub mod capture;
pub mod manager;
// D1-2 层 2/层 3（ADR-0051）：exec 子进程树 OS 级资源护栏与按需遥测。
pub mod resource_guard;
#[cfg(windows)]
pub mod resource_guard_windows;
mod tool;
mod types;

pub use manager::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll,
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, ExecSessionView, StopResult,
};
// v4.9 P4-4：工具类型面公开（crates/qaqh-process-tools/src/v2.rs 在同一 struct
// 上实现 AsyncTool v2 契约所需）。
pub use tool::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};
// crate 内测试面：ShellName/ExecCommandArgs 的白名单反序列化断言（exec/tests.rs）。
#[cfg(test)]
pub(crate) use tool::ShellName;
