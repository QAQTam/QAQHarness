//! QAQ-Harness 进程工具组（P2 crate split from qaqh-workspace）。
//!
//! 承载执行会话、共享进程控制原语与旧执行器内部实现。
//! 依赖 qaqh-sandbox（沙箱执行）、qaqh-types::policy（决策词汇）、qaqh-file-tools（exec 结果
//! 落 journal）、qaqh-tool-core（SDK）。
//!
//! P0-2：门面注入钩子（`hooks::EXEC_MAX_OUTPUT_CHARS` / `PROJECT_PROCESS`
//! 两个 `OnceLock<fn()>`）随线程态穿越一并退役——exec 输出上限随
//! [`qaqh_tool_core::tool_api::ToolCallContext::exec_max_output_chars`] 显式
//! 到达（fold policy 在执行入口注入）。
//!
//! v4.9 P4-4：v1 TypedTool/register/display 投影全部处决；模型面由
//! [`v2`] 的 `AsyncTool` 契约单源声明（ADR-0049 §决策四）。

pub mod exec;
pub mod exec_session;
pub mod process_registry;
// v4.9 P4-3：AsyncTool v2 迁移面（ADR-0049 §决策四）。
pub mod v2;

// ── 根 re-export：让搬移后的模块内 `crate::x` 路径保持可解析 ──

pub use qaqh_file_tools::file_mutate;
pub use qaqh_file_tools::support::{json_err, json_err_string, json_ok};
pub use qaqh_permission::permission;
pub use qaqh_tool_core::ToolRisk;
pub use qaqh_tool_core::tool_api;
pub use qaqh_tool_core::{
    EXEC_PROGRESS_CHANNEL_CAPACITY, ExecOutputStream, ExecProgressEvent, ExecProgressSender,
    ExecProgressTotals, bounded_exec_progress_channel,
};
pub use qaqh_types::platform::now_utc8;
pub use qaqh_types::{ToolResult, ToolStatus};

#[cfg(test)]
pub(crate) mod test_wire {
    //! v1 适配器的测试替身（`TypedToolAdapter` 已随 P4-4 处决）：typed Output
    //! → v1 wire 信封，让既有断言面保持 `ToolResult` 形状（file-tools 同款）。

    use qaqh_tool_core::tool_api::ToolExecutionError;

    use crate::ToolResult;

    pub(crate) fn wire_of<T: serde::Serialize>(
        run: impl FnOnce() -> Result<T, ToolExecutionError>,
        model_text: impl FnOnce(&T) -> String,
    ) -> ToolResult {
        match run() {
            Ok(output) => {
                let data = serde_json::to_value(&output).unwrap_or(serde_json::Value::Null);
                ToolResult::ok_data(data, model_text(&output))
            }
            Err(ToolExecutionError::Recoverable(error)) => ToolResult::error_with(
                error.code.as_str(),
                error.detail.clone(),
                error.retryable,
                error.hint.clone(),
            ),
            Err(ToolExecutionError::Fatal(fatal)) => {
                ToolResult::error_with("tool_fatal", fatal.message, false, None)
            }
        }
    }
}
