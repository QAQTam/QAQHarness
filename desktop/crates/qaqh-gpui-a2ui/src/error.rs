use std::fmt;

/// Fail-Closed errors emitted by the A2UI surface engine and RFC-6901 pointer evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum A2uiError {
    UnknownSurface(String),
    SurfaceAlreadyExists(String),
    InvalidCatalogId(String),
    MissingRoot(String),
    MissingComponent { parent: String, child: String },
    CycleDetected { component_id: String },
    DepthExceeded { component_id: String, depth: usize, max: usize },
    ComponentLimitExceeded { count: usize, max: usize },
    DataModelBudgetExceeded { bytes: usize, max: usize },
    TextBudgetExceeded { field: String, bytes: usize, max: usize },
    InvalidPointer(String),
    InvalidArrayIndex { segment: String },
    ArrayIndexOutOfBounds { index: usize, len: usize },
    CannotRemoveRoot,
    ForbiddenPayload(String),
    UnknownFunction(String),
    TypeMismatch { expected: &'static str, actual: String },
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
