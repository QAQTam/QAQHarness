//! Tool SDK v2 — `v4.9` 工具侧契约冻结（ADR-0049 §决策一至五）。
//!
//! 纯内核与内存自闭环：本模块不接生产注册表、不碰磁盘（除内存 Blob 外，
//! `ArtifactBlobStore` 的生产实现由宿主注入）。物理形态：
//!
//! | 模块 | 冻结内容 |
//! |---|---|
//! | [`spec`] | [`spec::AsyncTool`] / [`spec::ErasedAsyncTool`] / [`spec::ToolSpec`]（单源自声明） |
//! | [`scope`] | 三态 [`scope::ResourceScope`]（None / Declared / Opaque） |
//! | [`failure`] | [`failure::ToolFailure`]（`ErrorStage` 10 阶段闭集 + `ErrorDetail` 三面分级） |
//! | [`artifact`] | 封闭强类型 [`artifact::ToolArtifact`] + Blob 外置边界 + 三端纯投影 |
//! | [`registry`] | [`registry::NativeToolRegistry`] + 首回合冻结 [`registry::FrozenToolSurface`]（严格 Fail-Closed） |
//!
//! `clippy::result_large_err` 豁免（沿用 v1 `ToolExecutionError` 的先例）：
//! `ToolFailure` 是冻结的强类型错误边界——阶段/码/明细/链一体，宁可 136 字节
//! 的 Err 也不拆散契约语义。
//!
//! ## 与 v1 `tool_api` 的关系
//!
//! v1（`TypedTool` / `ToolOutcome` / `ToolResult` 七层信封）在 P4-3 全量迁移、
//! P4-4 物理处决前继续供生产使用；本模块**只增不改**：不 re-export v1 类型
//! 语义、不为 v1 添加兼容出口（宪法 #2）。P4-3 起全部内置工具改实现
//! [`spec::AsyncTool`]。

// ToolFailure 是冻结的强类型错误边界（ADR-0049 §决策二），与 v1
// `ToolExecutionError` 同一豁免先例。
#![allow(clippy::result_large_err)]

pub mod artifact;
pub mod dispatch;
pub mod failure;
pub mod registry;
pub mod scope;
pub mod spec;
#[cfg(test)]
mod tests;

pub use artifact::{
    extern_text_if_large, project_audit, project_model, project_v3_view, ArtifactBlobStore,
    AuditArtifactFacts, AuditResource, AuditResourceOp, Continuation, FoldPolicy,
    InMemoryBlobStore, McpServerCatalog, McpToolInfo, ModelToolOutput, ToolArtifact, V3ToolView,
    ContentRef2, DEFAULT_INLINE_TEXT_LIMIT,
};
pub use dispatch::{DispatchCall, DispatchOutcome, ToolDispatcher};
pub use failure::{
    project_model_failure, project_v3_failure, ErrorDetail, ErrorStage, McpFaultKind,
    ModelToolFailure, ToolErrorCode, ToolFailure, V3ToolFailure,
};
pub use registry::{
    DiagnosticSeverity, EffectiveToolPolicy, FrozenToolSurface, NativeToolRegistry,
    PolicyDiagnostic, RegistrySnapshot,
};
pub use scope::{OpaqueBoundary, ResourceAccess, ResourceScope};
pub use spec::{spawn_blocking_tool, AsyncTool, BoxToolFuture, ErasedAsyncTool, ToolDomain, ToolSpec};
