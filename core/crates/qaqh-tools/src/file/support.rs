
use qaqh_tool_core::ToolOutputPayload;
use qaqh_config_schema::platform::now_utc8;

pub fn arg_path(args: &serde_json::Value) -> Option<&str> {
    args.get("path")
        .or_else(|| args.get("file_path"))
        .and_then(serde_json::Value::as_str)
}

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

pub fn json_err(
    code: impl Into<String>,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> ToolOutputPayload {
    let hint = hint.into();
    ToolOutputPayload::error_with(code, message, false, Some(hint).filter(|h| !h.is_empty()))
}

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

    use crate::file::tool_api::ToolExecutionError;

    #[derive(Debug)]
    pub(crate) struct TestToolResult {
        pub payload: crate::file::ToolOutputPayload,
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

    pub(crate) fn wire_of_with_diff<T: serde::Serialize>(
        run: impl FnOnce() -> Result<T, ToolExecutionError>,
        model_text: impl FnOnce(&T) -> String,
        diff: impl FnOnce(&T) -> Option<String>,
    ) -> TestToolResult {
        match run() {
            Ok(output) => {
                let mut result = crate::file::ToolOutputPayload::ok(model_text(&output));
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
                payload: crate::file::ToolOutputPayload::error_with(
                    error.code.as_str(),
                    error.detail.clone(),
                    error.retryable,
                    error.hint.clone(),
                ),
                output: serde_json::Value::Null,
                details: error.details.clone().unwrap_or(serde_json::Value::Null),
            },
            Err(ToolExecutionError::Fatal(fatal)) => TestToolResult {
                payload: crate::file::ToolOutputPayload::error_with(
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
