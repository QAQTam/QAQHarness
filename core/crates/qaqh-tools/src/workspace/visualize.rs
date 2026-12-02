
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::workspace::tool_api::{ToolCallContext, ToolExecutionError};

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VisualizeArgs {
    /// Absolute forward-slash path of the widget fragment (`.html`) under widgets_dir.
    pub path: String,
    /// Short title for the widget card; defaults to the fragment basename.
    pub title: Option<String>,
    /// Optional layout mode; `"wide"` requests full-width.
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct VisualizeOutput {
    pub status: String,
    pub path: String,
    pub title: String,
    pub mode: Option<String>,
}

pub struct VisualizeTool;

impl VisualizeTool {

    #[allow(clippy::result_large_err)]
    pub fn execute(
        &self,
        _ctx: &ToolCallContext,
        args: VisualizeArgs,
    ) -> Result<VisualizeOutput, ToolExecutionError> {
        let path = args.path.trim();
        if path.is_empty() || !path.to_ascii_lowercase().ends_with(".html") {
            return Err(ToolExecutionError::Recoverable(
                crate::workspace::tool_api::ToolError::invalid_arguments(
                    "visualize: `path` must be a non-empty absolute .html path under widgets_dir"
                        .to_string(),
                )
                .with_retryable(true)
                .with_hint(
                    "Write the fragment first, then call visualize with its forward-slash absolute .html path.",
                ),
            ));
        }
        let title = args.title.unwrap_or_else(|| {
            path.rsplit(['/', '\\'])
                .next()
                .unwrap_or("widget")
                .to_string()
        });
        Ok(VisualizeOutput {
            status: "ok".to_string(),
            path: path.to_string(),
            title,
            mode: args.mode,
        })
    }
}
