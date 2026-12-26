use serde_json::Value;

use crate::tool_api::{ToolError, ToolErrorCode, ToolErrorKind, ToolExecutionError};

pub fn mutation_error(
    code: &str,
    message: impl Into<String>,
    hint: Option<&str>,
    details: Value,
) -> ToolExecutionError {
    mutation_error_with_retryable(code, message, None, hint, details)
}

pub fn mutation_error_with_retryable(
    code: &str,
    message: impl Into<String>,
    retryable: Option<bool>,
    hint: Option<&str>,
    details: Value,
) -> ToolExecutionError {
    let kind = if code == "stale_file" {
        ToolErrorKind::Conflict
    } else if code == "not_found" || code.ends_with("_not_found") {
        ToolErrorKind::NotFound
    } else {
        ToolErrorKind::Execution
    };
    let mut error = ToolError::new(kind, message);
    error.code = ToolErrorCode::parse_or_builtin(code, kind);
    if let Some(retryable) = retryable {
        error.retryable = retryable;
    }
    if let Some(hint) = hint {
        error = error.with_hint(hint);
    }
    error.details = Some(details);
    ToolExecutionError::Recoverable(error)
}

pub fn json_err_string(
    code: impl Into<String>,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> String {
    serde_json::json!({
        "timeis": qaqh_config_schema::platform::now_utc8(),
        "status": "error",
        "code": code.into(),
        "message": message.into(),
        "hint": hint.into(),
    })
    .to_string()
}

pub fn json_err(
    code: impl Into<String>,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> crate::ToolOutputPayload {
    let hint = hint.into();
    crate::ToolOutputPayload::error_with(code, message, false, Some(hint).filter(|h| !h.is_empty()))
}
