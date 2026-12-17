//! A2UI v1.0 `error` 模块（`ADR-0070`）。

use std::fmt;

/// Fail-Closed errors emitted by the A2UI surface engine and RFC-6901 pointer evaluator.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum A2uiError {
    /// 未知 Surface 标识。
    UnknownSurface(String),
    /// 同 `surface_id` 的 Surface 已存在。
    SurfaceAlreadyExists(String),
    /// 非法 catalog 标识。
    InvalidCatalogId(String),
    /// Surface 树缺少根组件。
    MissingRoot(String),
    /// 组件引用了不存在的子组件。
    MissingComponent {
        /// `parent` 详情。
        parent: String,
        /// `child` 详情。
        child: String,
    },
    /// 组件图存在环（Fail-Closed）。
    CycleDetected {
        /// `component_id` 详情。
        component_id: String,
    },
    /// 组件树深度超过预算。
    DepthExceeded {
        /// `component_id` 详情。
        component_id: String,
        /// `depth` 详情。
        depth: usize,
        /// `max` 详情。
        max: usize,
    },
    /// 组件数量超过预算。
    ComponentLimitExceeded {
        /// `count` 详情。
        count: usize,
        /// `max` 详情。
        max: usize,
    },
    /// DataModel 估算字节超过预算。
    DataModelBudgetExceeded {
        /// `bytes` 详情。
        bytes: usize,
        /// `max` 详情。
        max: usize,
    },
    /// 单文本字段超过预算。
    TextBudgetExceeded {
        /// `field` 详情。
        field: String,
        /// `bytes` 详情。
        bytes: usize,
        /// `max` 详情。
        max: usize,
    },
    /// 非法或不合法的 JSON Pointer。
    InvalidPointer(String),
    /// 数组段不是合法索引。
    InvalidArrayIndex {
        /// `segment` 详情。
        segment: String,
    },
    /// 数组索引越界。
    ArrayIndexOutOfBounds {
        /// `index` 详情。
        index: usize,
        /// `len` 详情。
        len: usize,
    },
    /// 禁止移除 DataModel 根节点。
    CannotRemoveRoot,
    /// 外部硬编码 payload（如 theme/brand）被拒绝。
    ForbiddenPayload(String),
    /// 调用了未声明的函数。
    UnknownFunction(String),
    /// 绑定值类型与目标类型不匹配。
    TypeMismatch {
        /// `expected` 详情。
        expected: &'static str,
        /// `actual` 详情。
        actual: String,
    },
}

impl fmt::Display for A2uiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSurface(id) => write!(f, "unknown A2UI surface: {id}"),
            Self::SurfaceAlreadyExists(id) => write!(f, "A2UI surface already exists: {id}"),
            Self::InvalidCatalogId(id) => write!(f, "invalid A2UI catalog_id: {id}"),
            Self::MissingRoot(id) => write!(f, "missing root component: {id}"),
            Self::MissingComponent { parent, child } => {
                write!(f, "component '{parent}' references missing child '{child}'")
            }
            Self::CycleDetected { component_id } => {
                write!(f, "cycle detected at component '{component_id}'")
            }
            Self::DepthExceeded { component_id, depth, max } => {
                write!(f, "component '{component_id}' exceeded max nesting depth ({depth} > {max})")
            }
            Self::ComponentLimitExceeded { count, max } => {
                write!(f, "surface component count exceeded limit ({count} > {max})")
            }
            Self::DataModelBudgetExceeded { bytes, max } => {
                write!(f, "data model size exceeded budget ({bytes} > {max} bytes)")
            }
            Self::TextBudgetExceeded { field, bytes, max } => {
                write!(f, "text field '{field}' exceeded budget ({bytes} > {max} bytes)")
            }
            Self::InvalidPointer(ptr) => write!(f, "invalid RFC-6901 JSON Pointer: '{ptr}'"),
            Self::InvalidArrayIndex { segment } => {
                write!(f, "invalid array index segment '{segment}' in JSON Pointer")
            }
            Self::ArrayIndexOutOfBounds { index, len } => {
                write!(f, "array index {index} out of bounds for length {len}")
            }
            Self::CannotRemoveRoot => write!(f, "cannot remove root data model via JSON Pointer"),
            Self::ForbiddenPayload(reason) => write!(f, "forbidden A2UI payload: {reason}"),
            Self::UnknownFunction(name) => write!(f, "undeclared A2UI function: '{name}'"),
            Self::TypeMismatch { expected, actual } => {
                write!(f, "type mismatch: expected {expected}, got {actual}")
            }
        }
    }
}

impl std::error::Error for A2uiError {}
