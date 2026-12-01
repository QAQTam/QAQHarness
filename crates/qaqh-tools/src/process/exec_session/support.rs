use qaqh_tool_core::ToolCallOutcome;

use super::manager::{ExecManagerError, ExecManagerErrorKind};

pub(super) fn failed_outcome(code: &str, message: String) -> ToolCallOutcome {
    ToolCallOutcome::Failed {
        error: qaqh_tool_core::SessionToolError {
            code: code.to_string(),
            message,
            retryable: false,
            details_ref: None,
        },
    }
}

pub(super) fn status_suffix(exit_code: i32) -> String {
    if exit_code < 0 {
        format!(" (0x{:08X})", exit_code as u32)
    } else {
        String::new()
    }
}

pub(super) fn manager_error(
    kind: ExecManagerErrorKind,
    message: String,
    bytes_written: usize,
) -> ExecManagerError {
    ExecManagerError {
        kind,
        message,
        bytes_written,
    }
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}