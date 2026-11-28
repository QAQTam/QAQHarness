//! qaqh-ptc-qjs — Code Mode v2（`oxc + rquickjs`）最小 PoC（P4-C 实验 crate）。
//!
//! ADR-0049 §决策六 冻结接缝的最小实现与反证：
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`strip`] | oxc TS 剥除流水线（包装 FunctionBody + 语法错行号还原 + 单函数体守卫） |
//! | [`contract`] | `ToolCallError` 强类型 JS 契约（直接投影自 `qaqh-tool-core::v2::ToolFailure` 模型面） |
//! | [`sandbox`] | rquickjs（quickjs-ng）加固沙箱：内存硬顶 / 中断硬闸 / 零环境权限 + 跨轮 `state` 槽 |
//! | [`bridge`] | `tools.*` 异步桥（宿主经 channel 在主 Tokio 池执行，`<parent>:ptc:<seq>` 子调用） |
//! | [`runner`] | FunctionBody 运行编排（看门狗 / 终态分类 / state 生命周期） |
//!
//! 本 crate 刻意不进主 workspace、不接任何生产接线（P4-C 硬约束）；
//! 验证命令：`cargo test -j2 -p qaqh-ptc-qjs`（在 crate 目录内执行）。

#![deny(missing_docs)]

pub mod bridge;
pub mod contract;
pub mod runner;
pub mod sandbox;
pub mod strip;

#[cfg(test)]
mod tests;

pub use bridge::{SubCallRecord, ToolBridge, ToolHost};
pub use contract::{ToolCallErrorView, TOOL_CALL_ERROR_NAME};
pub use runner::{
    run_function_body, RunFailureKind, RunOptions, RunOutcome, RunReport, UnhandledToolError,
};
pub use sandbox::{Sandbox, SandboxLimits, STATE_GLOBAL};
pub use strip::{strip_function_body_ts, wrap_function_body, TsSyntaxFailure, WRAPPER_HEAD_LINES};
