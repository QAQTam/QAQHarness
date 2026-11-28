//! 工具结果信封助手（自门面 lib.rs 收敛而来，qaqh-workspace 转为 re-export）。

use qaqh_types::ToolOutputPayload;
use qaqh_types::platform::now_utc8;

/// 原始 args 里的文件路径：canonical `path`，兼收 Claude 标准拼写 `file_path`。
///
/// 供**读原始 JSON 的投影层**使用（display / code_delta）。typed 反序列化那一侧
/// 由各 Args 的 `#[serde(alias = "file_path")]` 承担，两处必须同源，否则会出现
/// 「工具执行成功但 UI 头部的路径是空的」。
pub fn arg_path(args: &serde_json::Value) -> Option<&str> {
    args.get("path")
        .or_else(|| args.get("file_path"))
        .and_then(serde_json::Value::as_str)
}

/// Build a JSON success response for tools that only need a status message.
/// Extra fields can be added via `extra`.
pub fn json_ok(extra: serde_json::Value) -> String {
    let mut v = serde_json::json!({"timeis": now_utc8(), "status": "ok"});
    if let Some(obj) = v.as_object_mut() {
        if let Some(ext) = extra.as_object() {
            for (k, val) in ext {
                obj.insert(k.clone(), val.clone());
            }
        } else if !extra.is_null() {
            obj.insert("content".to_string(), extra);
        }
    }
    v.to_string()
}

/// Build a structured error [`ToolResult`] (canonical `ToolError` fields:
/// code / message / retryable / hint). Historic name retained; the legacy
/// JSON-envelope string form only survives in `todo.rs` (its `Err(String)`
/// channel crosses into `qaqh-runtime::service` — see `todo_err` there).
pub fn json_err(
    code: impl Into<String>,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> ToolOutputPayload {
    let hint = hint.into();
    ToolOutputPayload::error_with(code, message, false, Some(hint).filter(|h| !h.is_empty()))
}

/// Legacy string-JSON error envelope — ONLY for functions whose error channel
/// is `String` (todo.rs `Err(String)` crosses into `qaqh-runtime::service`;
/// web.rs `web_fetch` returns `String`). Do not use in new code: prefer
/// [`json_err`] which returns a structured [`ToolResult`].
pub fn json_err_string(
    code: impl Into<String>,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> String {
    serde_json::json!({
        "timeis": now_utc8(),
        "status": "error",
        "code": code.into(),
        "message": message.into(),
        "hint": hint.into(),
    })
    .to_string()
}

#[cfg(test)]
pub(crate) mod test_wire {
    //! v1 适配器的测试替身（typed 适配壳已随 P4-4 处决）：typed Output
    //! → wire 载荷，让既有断言面保持 `ToolOutputPayload` 形状。

    use crate::tool_api::ToolExecutionError;

    /// 测试替身结果：wire 载荷 + typed Output 的 JSON 序列（pending_id 等
    /// 结构化字段的历史 `data` 槽读数口，v4.10 P5-4 显式化）。
    /// 失败分支的结构化重试元数据（match_count/total_lines 等）读
    /// `details`——live 面在 `ToolExecutionError::to_v2_failure`（消费
    /// `path`/`closest_match` 进 v2/v3 管线）；模型 wire 载荷不携带。
    #[derive(Debug)]
    pub(crate) struct TestToolResult {
        pub payload: crate::ToolOutputPayload,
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
        wire_of_with_diff(run, model_text, |_| None)
    }

    /// 带 diff 钩子的变体：mutation 族工具的展示面行差由此挂回载荷
    /// （生产路径在 `execution.rs` 的 v2 结算上,这里只服务测试替身）。
    pub(crate) fn wire_of_with_diff<T: serde::Serialize>(
        run: impl FnOnce() -> Result<T, ToolExecutionError>,
        model_text: impl FnOnce(&T) -> String,
        diff: impl FnOnce(&T) -> Option<String>,
    ) -> TestToolResult {
        match run() {
            Ok(output) => {
                let mut result = crate::ToolOutputPayload::ok(model_text(&output));
                if let Some(diff) = diff(&output) {
                    result = result.with_diff(diff);
                }
                TestToolResult {
                    payload: result,
                    output: serde_json::to_value(&output)
                        .unwrap_or(serde_json::Value::Null),
                    details: serde_json::Value::Null,
                }
            }
            Err(ToolExecutionError::Recoverable(error)) => TestToolResult {
                payload: crate::ToolOutputPayload::error_with(
                    error.code.as_str(),
                    error.detail.clone(),
                    error.retryable,
                    error.hint.clone(),
                ),
                output: serde_json::Value::Null,
                details: error.details.clone().unwrap_or(serde_json::Value::Null),
            },
            Err(ToolExecutionError::Fatal(fatal)) => TestToolResult {
                payload: crate::ToolOutputPayload::error_with(
                    "tool_fatal",
                    fatal.message,
                    false,
                    None,
                ),
                output: serde_json::Value::Null,
                details: serde_json::Value::Null,
            },
        }
    }
}
