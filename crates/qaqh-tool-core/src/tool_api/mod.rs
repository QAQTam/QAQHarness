//! Tool SDK 核心类型（v4.9 P4-4 后的残余面）。
//!
//! v1 `TypedTool` / `ToolOutcome` / `ToolProjection` / display 投影 / 动态
//! 适配器已随 ADR-0049 P4-4 物理处决；本模块只保留 v2 [`super::v2`] 契约
//! 仍消费的共享底座：
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`descriptor`] | [`ToolName`] / [`ToolDescriptor`] / 暴露面 / 来源 / 预算 |
//! | [`capabilities`] | [`ToolCapabilities`]（编排能力声明） |
//! | [`context`] | [`ToolCallContext`] / 取消 / 来源 / 模式 |
//! | [`error`] | [`ToolError`] / [`FatalToolError`] / [`ToolExecutionError`] |
//! | [`lenient`] | 类型级 wire 容错（`deserialize_with`）：schema 看不见的字段也吃字符串数字 |
//! | [`official_web`] | 官方网页工具端口（fetch/search，按调用注入，非全局） |
//! | [`schema`] | 紧凑 schema 生成器（schema 单一事实源 = 类型） |
//! | [`args`] | canonical 字段名 + 共享参数类型 |

pub mod args;
pub mod capabilities;
pub mod context;
pub mod descriptor;
pub mod error;
pub mod lenient;
pub mod official_web;
pub mod schema;

pub use args::{CommandArgs, OffsetLimit, PathArg, PatternArg};
pub use capabilities::{Concurrency, ToolCapabilities};
pub use context::{
    ResourceOomFact,
    CancellationToken, ExecCommandRequest, ExecCommandResult, ExecSessionHost, SandboxMode,
    SandboxSpec, ToolCallContext, ToolCallSource, WriteStdinRequest,
};
pub use descriptor::{
    DescriptorError, Namespace, NativeTextRepresentation, OutputBudget, ToolDescriptor,
    ToolExposure, ToolName, ToolSource,
};
pub use official_web::{OfficialHit, OfficialPage, OfficialWebBackend, OfficialWebTools};
pub use error::{
    FatalToolError, ToolError, ToolErrorCode, ToolErrorCodeError, ToolErrorKind, ToolExecutionError,
};
pub use qaqh_types::ToolStatus;
