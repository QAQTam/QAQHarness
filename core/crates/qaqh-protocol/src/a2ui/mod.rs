//! A2UI v1.0 强类型 Surface 契约（`ADR-0070`）：零 JSON 依赖、`postcard` 位置编码。
//!
//! 本模块承载纯 Rust 线缆/状态机 DTO：14 类原生组件 Catalog、[`A2uiValue`] DataModel、
//! RFC-6901 [`JsonPointer`] 求值器、Fail-Closed 环路/预算守卫与 [`SurfaceDocument`] 状态机。
//! LLM/ACP JSON 入口的解析与校验收口在工具层（`qaqh-tools`），本模块不依赖任何 JSON 库。

pub(crate) mod error;
pub(crate) mod model;
pub(crate) mod pointer;
pub(crate) mod surface;
pub(crate) mod validate;
pub(crate) mod value;

pub use error::A2uiError;
pub use model::{
    A2uiAction, A2uiActionInvocation, A2uiActionParam, A2uiActionTarget, A2uiAlign, A2uiBoundValue,
    A2uiButtonVariant, A2uiCallerPolicy, A2uiChoiceOption, A2uiComponent, A2uiComponentKind,
    A2uiDirection, A2uiFunctionDecl, A2uiNumber, A2uiSurfaceOp, A2uiTabItem, A2uiTableColumn, A2uiTextVariant,
    A2uiTone, BoundBool, BoundNumber, BoundString, BoundStrings,
};
pub use pointer::JsonPointer;
pub use surface::{SurfaceDocument, SurfaceRegistry};
pub use value::{A2uiValue, estimate_value_bytes};

/// 安全与内存预算硬限（8 GiB 宿主机保护，`ADR-0070`）。
pub const MAX_COMPONENTS_PER_SURFACE: usize = 256;
/// 组件树最大嵌套深度。
pub const MAX_TREE_DEPTH: usize = 16;
/// 单 Surface DataModel 估算字节上限（256 KiB）。
pub const MAX_DATA_MODEL_BYTES: usize = 256 * 1024;
/// 单文本字段字节上限（32 KiB）。
pub const MAX_TEXT_BYTES: usize = 32 * 1024;

/// 默认 Catalog 标识（阶段一首批 14 组件强类型 Catalog）。
pub const DEFAULT_CATALOG_ID: &str = "qaqh.a2ui.v1";
