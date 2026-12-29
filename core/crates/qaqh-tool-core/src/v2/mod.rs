
#![allow(clippy::result_large_err)]

pub mod arg_preview;
pub mod artifact;
pub mod artifact_view;
pub mod artifact_disk;
pub mod dispatch;
pub mod failure;
mod fold;
pub mod registry;
pub mod scope;
pub mod spec;
pub mod turn;
#[cfg(test)]
mod tests;

pub use arg_preview::{
    clean_capped, extract_description_from_args_json, extract_target_summary_from_args_json,
    extract_target_summary_from_map, first_line_capped, format_search_target,
    format_target_files_summary,
};
pub use artifact::{
    extern_text_if_large, project_audit, project_model, project_model_for_tool,
    ArtifactBlobStore,
    AuditArtifactFacts, AuditResource, AuditResourceOp, Continuation, ExploreEntry,
    ExploreLangCount, FoldPolicy, InMemoryBlobStore, McpServerCatalog, McpToolInfo,
    ModelToolOutput, ToolArtifact,
    ContentRef2, DEFAULT_INLINE_TEXT_LIMIT,
};
pub use artifact_view::{project_v3_view, V3ToolView};
pub use artifact_disk::{
    DiskArtifactBlobStore, DEFAULT_ARTIFACT_BUDGET_BYTES,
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
pub use spec::{
    inject_description_property, spawn_blocking_tool, strip_description, AsyncTool, BoxToolFuture,
    ErasedAsyncTool,
    ToolDisplayMeta, ToolDomain, ToolModeMembership, ToolSpec,
};
pub use turn::{ControlPlaneCapabilities, ControlPlaneKind, ControlPlaneTool, TurnDirective};
