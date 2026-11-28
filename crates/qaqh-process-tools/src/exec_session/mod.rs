//! 会话级 exec 生命周期内核。

pub mod capture;
pub mod manager;
mod tool;

pub use manager::{
    ExecManagerError, ExecManagerErrorKind, ExecSessionManager, ExecSessionPoll,
    ExecSessionPublisher, ExecSessionResult, ExecSessionStart, StopResult,
};
// v4.9 P4-3：工具类型面公开（crates/qaqh-process-tools/src/v2.rs 在同一 struct
// 上实现 AsyncTool v2 契约所需；v1 `register` 之外的第二个消费者）。
pub use tool::{
    ExecCommandArgs, ExecCommandTool, ExecSessionToolOutput, WriteStdinArgs, WriteStdinTool,
};
pub use tool::register;
// crate 内测试面：ShellName/ExecCommandArgs 的白名单反序列化断言（exec/tests.rs）。
#[cfg(test)]
pub(crate) use tool::ShellName;
