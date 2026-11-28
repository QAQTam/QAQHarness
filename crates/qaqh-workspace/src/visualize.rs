//! visualize 工具（widget-directive C2：结构化 RingingV2 指令）。
//!
//! 模型把 fragment 写进 widgets_dir 后调用本工具声明渲染意图。args 仅
//! `path/title/mode`，全程无 PUA 码位——免疫云传输对私用区"隐形字符"的
//! 双向清洗（Qoder/qwen 实测剥 U+E200/E201/E202）。前端从 ToolStep.argsJson
//! 挂 iframe 沙箱（host/bridge/widget-states 不变）；本工具只校验形状并回
//! ack，渲染由前端完成，状态回流仍走既有 `<widget-state>` reminder 通道。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::tool_api::{ToolCallContext, ToolExecutionError};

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
    /// v4.9 P4-4：v1 `TypedTool::run` 下沉为 inherent 方法；v2 桥（crate::v2）
    /// 经此入口复用业务逻辑。
    #[allow(clippy::result_large_err)] // ToolExecutionError is the frozen typed boundary.
    pub fn execute(
        &self,
        _ctx: &ToolCallContext,
        args: VisualizeArgs,
    ) -> Result<VisualizeOutput, ToolExecutionError> {
        let path = args.path.trim();
        if path.is_empty() || !path.to_ascii_lowercase().ends_with(".html") {
            return Err(ToolExecutionError::Recoverable(
                crate::tool_api::ToolError::invalid_arguments(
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
