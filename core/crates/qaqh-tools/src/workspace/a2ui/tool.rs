
use std::sync::Arc;

use qaqh_protocol::a2ui::A2uiSurfaceOp;
use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, ToolCapabilities};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ResourceScope, ToolArtifact, ToolDomain, ToolSpec,
};
use qaqh_tool_core::{OutputBudget, ToolCallContext, ToolName, ToolRisk};
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};
use serde::Deserialize;
use serde_json::Value;

use super::compile::{A2uiEntryError, decode_surface_json};

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct A2uiToolArgs {
    /// A2UI v1.0 JSON op object (`CreateSurface`, `UpdateComponents`, `UpdateDataModel`, or
    /// `DeleteSurface`). Load the `qaqh-a2ui` skill via `skill_list` for full component fields
    /// and a minimal valid example.
    pub op: serde_json::Map<String, Value>,
}

const CONSTRAINTS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: std::time::Duration::from_secs(1),
    idempotent: false,
    workspace_bound: false,
    interactive: true,
    image_output: false,
};

pub struct A2uiTool;

impl AsyncTool for A2uiTool {
    type Args = A2uiToolArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("a2ui").expect("static tool name must be valid"),
            domain: ToolDomain::Visualization,
            description: "Mount/update a native A2UI v1.0 surface via `op` (CreateSurface with catalogId=\"qaqh.a2ui.v1\", UpdateComponents, UpdateDataModel, DeleteSurface). Pure catalog components with {\"path\":\"/...\"} bindings; no HTML/CSS. Load `qaqh-a2ui` via skill_list first."
                .to_string(),
            category: ToolCategory::Read,
            risk: ToolRisk::ReadOnly,
            capabilities: CONSTRAINTS,
            output_budget: OutputBudget::default(),
            default_timeout: std::time::Duration::from_secs(30),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &[
            "ui",
            "surface",
            "widget",
            "render",
            "visualize",
            "dashboard",
            "panel",
            "card",
            "table",
            "interactive",
            "chart",
        ]
    }

    fn mode_membership(&self) -> qaqh_tool_core::v2::ToolModeMembership {
        qaqh_tool_core::v2::ToolModeMembership {
            standard_direct: true,
            ..qaqh_tool_core::v2::ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, _ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        Box::pin(std::future::ready(compile_args_artifact(args)))
    }
}

pub fn compile_args_artifact(args: A2uiToolArgs) -> Result<ToolArtifact, ToolFailure> {
    let text = serde_json::to_string(&args.op).map_err(|error| {
        ToolFailure::new(
            ErrorStage::Execution,
            ToolErrorCode::field_violation(),
            ErrorDetail::FieldViolation {
                field: "op".to_string(),
                reason: format!("A2UI op encode failed: {error}"),
            },
        )
    })?;
    let op = decode_surface_json(&text).map_err(entry_to_failure)?;
    let (surface_id, revision) = match &op {
        A2uiSurfaceOp::CreateSurface { surface_id, .. } => (surface_id.clone(), 1),
        A2uiSurfaceOp::UpdateComponents { surface_id, .. }
        | A2uiSurfaceOp::UpdateDataModel { surface_id, .. } => (surface_id.clone(), 0),
        A2uiSurfaceOp::DeleteSurface { surface_id } => (surface_id.clone(), 0),
        A2uiSurfaceOp::StreamPatch { surface_id, .. } => {
            return Err(ToolFailure::new(
                ErrorStage::ArgsDecode,
                ToolErrorCode::field_violation(),
                ErrorDetail::FieldViolation {
                    field: "op".to_string(),
                    reason: format!("StreamPatch is internal-only for surface `{surface_id}`"),
                },
            ));
        }
    };
    Ok(ToolArtifact::SurfaceAck { surface_id, revision })
}

fn entry_to_failure(error: A2uiEntryError) -> ToolFailure {
    let hint = format!(
        "{} (Call skill_list with name=\"qaqh-a2ui\" for the complete A2UI v1.0 grammar and example.)",
        error.hint
    );
    ToolFailure::new(
        ErrorStage::ArgsDecode,
        ToolErrorCode::field_violation(),
        ErrorDetail::FieldViolation {
            field: "op".to_string(),
            reason: error.detail,
        },
    )
    .with_hint(hint)
}
