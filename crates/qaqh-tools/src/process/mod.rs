
pub mod exec;
pub mod exec_session;
// 进程组的 os 级直调（`libc::killpg`：进程树硬杀）在本模块是必要手段；crate 根级
// lint 为 `deny(unsafe_code)`，此处精确放开到该模块（该文件 >1,000 行受净行数管制，
// 不在文件内开 lint 头）。
#[allow(unsafe_code)]
pub mod process_registry;

pub mod v2;

pub use crate::file::file_mutate;
pub use crate::file::support::{json_err, json_err_string, json_ok};
pub use crate::permission::permission;
pub use qaqh_tool_core::ToolRisk;
pub use qaqh_tool_core::tool_api;
pub use qaqh_tool_core::{
    EXEC_PROGRESS_CHANNEL_CAPACITY, ExecOutputStream, ExecProgressEvent, ExecProgressSender,
    ExecProgressTotals, bounded_exec_progress_channel,
};
pub use qaqh_config::platform::now_utc8;
pub use qaqh_tool_core::ToolOutputPayload;
pub use qaqh_tool_core::tool_payload::ToolStatus;

#[cfg(test)]
pub(crate) mod test_wire {

    use qaqh_tool_core::tool_api::ToolExecutionError;

    use crate::process::ToolOutputPayload;

    #[derive(Debug)]
    pub(crate) struct TestToolResult {
        pub payload: ToolOutputPayload,
        pub output: serde_json::Value,
        pub details: serde_json::Value,
    }

    impl TestToolResult {
        pub fn is_success(&self) -> bool {
            self.payload.is_success()
        }
        pub fn model_text(&self) -> &str {
            self.payload.model_text()
        }
    }

    pub(crate) fn wire_of<T: serde::Serialize>(
        run: impl FnOnce() -> Result<T, ToolExecutionError>,
        model_text: impl FnOnce(&T) -> String,
    ) -> TestToolResult {
        match run() {
            Ok(output) => TestToolResult {
                payload: ToolOutputPayload::ok(model_text(&output)),
                output: serde_json::to_value(&output).unwrap_or(serde_json::Value::Null),
                details: serde_json::Value::Null,
            },
            Err(ToolExecutionError::Recoverable(error)) => TestToolResult {
                payload: ToolOutputPayload::error_with(
                    error.code.as_str(),
                    error.detail.clone(),
                    error.retryable,
                    error.hint.clone(),
                ),
                output: serde_json::Value::Null,

                details: error.details.clone().unwrap_or(serde_json::Value::Null),
            },
            Err(ToolExecutionError::Fatal(fatal)) => TestToolResult {
                payload: ToolOutputPayload::error_with("tool_fatal", fatal.message, false, None),
                output: serde_json::Value::Null,
                details: serde_json::Value::Null,
            },
        }
    }
}
