#![forbid(unsafe_code)]

//! Pure Rust A2UI v1.0 surface state machine and DataModel engine.
//!
//! Zero `serde_json`, zero `gpui`, zero `ratatui` dependencies.
//! Stage A shares this single source of truth across `qaqh-gpui-session` and `qaqh-tui`;
//! Stage B promotes the wire DTOs into `qaqh-protocol::surface`.

pub mod error;
pub mod model;
pub mod pointer;
pub mod surface;
mod validate;
pub mod value;

#[cfg(test)]
mod tests;

/// Security and memory budget limits (8 GiB host protection).
pub const MAX_COMPONENTS_PER_SURFACE: usize = 256;
pub const MAX_TREE_DEPTH: usize = 16;
pub const MAX_DATA_MODEL_BYTES: usize = 256 * 1024;
pub const MAX_TEXT_BYTES: usize = 32 * 1024;
pub const DEFAULT_CATALOG_ID: &str = "qaqh.a2ui.v1";

pub use error::A2uiError;
pub use model::{
    A2uiAction, A2uiActionInvocation, A2uiActionParam, A2uiActionTarget, A2uiAlign, A2uiBoundValue,
    A2uiButtonVariant, A2uiCallerPolicy, A2uiChoiceOption, A2uiComponent, A2uiComponentKind,
    A2uiDirection, A2uiFunctionDecl, A2uiSurfaceOp, A2uiTabItem, A2uiTableColumn, A2uiTextVariant,
    A2uiTone, BoundBool, BoundNumber, BoundString, BoundStrings,
};
pub use pointer::JsonPointer;
pub use surface::{SurfaceDocument, SurfaceRegistry};
pub use value::{A2uiValue, estimate_value_bytes};
