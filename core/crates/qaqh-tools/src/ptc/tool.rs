use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::ToolRisk;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCallContext, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErrorDetail, ErrorStage, OpaqueBoundary, ResourceScope, ToolDomain,
    ToolErrorCode, ToolFailure, ToolSpec,
};

use crate::workspace::permission::ToolCategory;

#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunCodeArgs {
    /// Body of `async function __qaq_main__(tools, state, console)` in erasable TypeScript/JS
    pub code: String,
    /// Optional watchdog timeout in ms (default 30000, max 120000)
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Reset the persistent cross-turn `state` object before running
    #[serde(default)]
    pub reset: Option<bool>,
}

pub struct RunCodeTool;

impl AsyncTool for RunCodeTool {
    type Args = RunCodeArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new(qaqh_tool_core::PTC_TOOL_NAME).expect("static tool name"),
            domain: ToolDomain::ControlPlane,
            description: "Run an async TypeScript/JS body in isolated QuickJS (`tools.*`, `state`, `console`) to batch file/exec operations in one turn."
                .to_string(),
            category: ToolCategory::Exec,
            risk: ToolRisk::Write,
            capabilities: ToolCapabilities {
                concurrency: Concurrency::Exclusive,
                streaming: false,
                cancel_grace: Duration::from_secs(5),
                idempotent: false,
                workspace_bound: true,
                interactive: true,
                image_output: true,
            },
            output_budget: OutputBudget {
                model_chars: Some(16_000),
                exec_max_output_chars: None,
            },
            default_timeout: Duration::from_secs(120),
        }
    }

    fn display_meta(&self) -> qaqh_tool_core::v2::ToolDisplayMeta {
        qaqh_tool_core::v2::ToolDisplayMeta::new(
            qaqh_protocol::ToolIcon::Terminal,
            "执行代码脚本",
            "已执行脚本",
        )
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::Opaque(OpaqueBoundary::ProgrammaticSubcalls)
    }

    fn run(&self, _ctx: Arc<ToolCallContext>, _args: Self::Args) -> BoxToolFuture {
        Box::pin(async {
            Err(ToolFailure::new(
                ErrorStage::Execution,
                ToolErrorCode::sandbox_blocked(),
                ErrorDetail::SandboxBlocked {
                    reason: "run_code requires session PTC host".to_string(),
                },
            ))
        })
    }
}
