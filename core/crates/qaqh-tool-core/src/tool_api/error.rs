
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorKind {

    InvalidArguments,

    NotFound,

    Conflict,

    PermissionDenied,

    Unauthorized,

    Timeout,

    Cancelled,

    Network,

    Execution,

    Unavailable,

    Custom,
}

impl ToolErrorKind {

    pub fn builtin_code(self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidArguments => "invalid_arguments",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::PermissionDenied => "permission_denied",
            Self::Unauthorized => "unauthorized",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Network => "network",
            Self::Execution => "execution",
            Self::Unavailable => "unavailable",
            Self::Custom => return None,
        })
    }

    pub fn iter_builtin_codes() -> impl Iterator<Item = &'static str> {
        [
            Self::InvalidArguments,
            Self::NotFound,
            Self::Conflict,
            Self::PermissionDenied,
            Self::Unauthorized,
            Self::Timeout,
            Self::Cancelled,
            Self::Network,
            Self::Execution,
            Self::Unavailable,
        ]
        .into_iter()
        .filter_map(Self::builtin_code)
    }

    pub fn default_retryable(self) -> bool {
        matches!(self, Self::Timeout | Self::Network | Self::Unavailable)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ToolErrorCode(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolErrorCodeError {

    pub reason: &'static str,
}

impl ToolErrorCode {

    pub fn parse(raw: &str) -> Result<Self, ToolErrorCodeError> {
        if raw.is_empty() {
            return Err(ToolErrorCodeError {
                reason: "code 不得为空",
            });
        }
        let mut chars = raw.chars();
        match chars.next() {
            Some(first) if first.is_ascii_lowercase() => {}
            _ => {
                return Err(ToolErrorCodeError {
                    reason: "code 首字符必须为小写字母",
                });
            }
        }
        for c in chars {
            if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                return Err(ToolErrorCodeError {
                    reason: "code 仅允许 [a-z0-9_]",
                });
            }
        }
        Ok(Self(raw.to_owned()))
    }

    pub fn builtin(kind: ToolErrorKind) -> Option<Self> {
        kind.builtin_code().map(|code| Self(code.to_owned()))
    }

    pub fn parse_or_builtin(raw: &str, fallback_kind: ToolErrorKind) -> Self {
        Self::parse(raw).unwrap_or_else(|_| {
            Self::builtin(fallback_kind).unwrap_or_else(|| Self("tool_error".to_owned()))
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ToolErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug)]
pub struct ToolError {

    pub kind: ToolErrorKind,

    pub code: ToolErrorCode,

    pub detail: String,

    pub retryable: bool,

    pub hint: Option<String>,

    pub details: Option<serde_json::Value>,

    source: Option<anyhow::Error>,
}

impl ToolError {

    pub fn new(kind: ToolErrorKind, detail: impl Into<String>) -> Self {
        let code = ToolErrorCode::builtin(kind)
            .unwrap_or_else(|| ToolErrorCode("custom_unspecified".to_owned()));
        Self {
            kind,
            code,
            detail: detail.into(),
            retryable: kind.default_retryable(),
            hint: None,
            details: None,
            source: None,
        }
    }

    pub fn custom(
        code: ToolErrorCode,
        detail: impl Into<String>,
    ) -> Result<Self, ToolErrorCodeError> {
        if ToolErrorKind::iter_builtin_codes().any(|builtin| builtin == code.0) {
            return Err(ToolErrorCodeError {
                reason: "Custom code 不得与内置码重名（建议带工具前缀，如 mcp_rate_limited）",
            });
        }
        Ok(Self {
            kind: ToolErrorKind::Custom,
            code,
            detail: detail.into(),
            retryable: false,
            hint: None,
            details: None,
            source: None,
        })
    }

    pub fn invalid_arguments(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::InvalidArguments, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::NotFound, detail)
    }

    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Conflict, detail)
    }

    pub fn permission_denied(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::PermissionDenied, detail)
    }

    pub fn timeout(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Timeout, detail)
    }

    pub fn cancelled(detail: impl Into<String>) -> Self {
        Self::new(ToolErrorKind::Cancelled, detail)
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_source(mut self, source: anyhow::Error) -> Self {
        self.source = Some(source);
        self
    }

    pub fn source(&self) -> Option<&anyhow::Error> {
        self.source.as_ref()
    }
}

#[derive(Debug)]
pub struct FatalToolError {

    pub code: String,

    pub message: String,

    source: Option<anyhow::Error>,
}

impl FatalToolError {

    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            source: None,
        }
    }

    pub fn with_source(mut self, source: anyhow::Error) -> Self {
        self.source = Some(source);
        self
    }

    pub fn source(&self) -> Option<&anyhow::Error> {
        self.source.as_ref()
    }
}

#[derive(Debug)]
pub enum ToolExecutionError {

    Recoverable(ToolError),

    Fatal(FatalToolError),
}

impl ToolExecutionError {

    pub fn is_fatal(&self) -> bool {
        matches!(self, Self::Fatal(_))
    }
}

impl From<ToolError> for ToolExecutionError {
    fn from(error: ToolError) -> Self {
        Self::Recoverable(error)
    }
}

impl From<FatalToolError> for ToolExecutionError {
    fn from(error: FatalToolError) -> Self {
        Self::Fatal(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_parse_accepts_snake_case() {
        for raw in [
            "invalid_arguments",
            "mcp_rate_limited",
            "edit_hash_mismatch",
        ] {
            assert!(ToolErrorCode::parse(raw).is_ok(), "{raw} 应合法");
        }
    }

    #[test]
    fn code_parse_rejects_malformed() {
        for raw in [
            "",
            "Invalid",
            "TOOL_ERROR",
            "_x",
            "mcp.rate_limited",
            "a b",
            "全角",
        ] {
            assert!(ToolErrorCode::parse(raw).is_err(), "{raw} 应非法");
        }
    }

    #[test]
    fn builtin_codes_derive_from_kind() {
        let code = ToolErrorCode::builtin(ToolErrorKind::NotFound).expect("内置 code");
        assert_eq!(code.as_str(), "not_found");
        assert_eq!(ToolErrorCode::builtin(ToolErrorKind::Custom), None);
    }

    #[test]
    fn custom_rejects_builtin_collision() {
        let ok = ToolErrorCode::parse("mcp_rate_limited").expect("valid");
        assert!(ToolError::custom(ok, "限流").is_ok());

        let builtin = ToolErrorCode::parse("not_found").expect("valid");
        assert!(
            ToolError::custom(builtin, "x").is_err(),
            "Custom code 不得与内置码重名"
        );
    }

    #[test]
    fn parse_or_builtin_keeps_conforming_and_falls_back() {
        let kept = ToolErrorCode::parse_or_builtin("edit_hash_mismatch", ToolErrorKind::Execution);
        assert_eq!(kept.as_str(), "edit_hash_mismatch");
        let legacy = ToolErrorCode::parse_or_builtin("TOOL_ERROR", ToolErrorKind::Execution);
        assert_eq!(legacy.as_str(), "execution", "非法码回退 kind 内置码");
        let custom_fallback = ToolErrorCode::parse_or_builtin("", ToolErrorKind::Custom);
        assert_eq!(
            custom_fallback.as_str(),
            "tool_error",
            "Custom 无内置码时兜底"
        );
    }

    #[test]
    fn new_derives_retryable_from_kind() {
        assert!(ToolError::timeout("t").retryable, "超时默认可重试");
        assert!(!ToolError::invalid_arguments("a").retryable);
        assert!(!ToolError::cancelled("c").retryable);
    }

    #[test]
    fn custom_kind_via_new_keeps_conforming_fallback_code() {
        let error = ToolError::new(ToolErrorKind::Custom, "x");
        assert_eq!(
            error.code.as_str(),
            "custom_unspecified",
            "回退 code 仍为合法形态"
        );
    }

    #[test]
    fn execution_error_distinguishes_fatal() {
        let recoverable: ToolExecutionError = ToolError::not_found("f").into();
        assert!(!recoverable.is_fatal());
        let fatal: ToolExecutionError = FatalToolError::new("registry_corrupt", "x").into();
        assert!(fatal.is_fatal());
    }

    #[test]
    fn to_v2_failure_maps_kind_and_code_keywords() {
        let missing = ToolError::not_found("no such file");
        let failure = ToolExecutionError::Recoverable(missing).to_v2_failure();
        assert_eq!(failure.stage, crate::v2::ErrorStage::Execution);
        assert_eq!(failure.code.as_str(), "resource_missing");

        let cancelled: ToolExecutionError = ToolError::cancelled("stop").into();
        let failure = cancelled.to_v2_failure();
        assert_eq!(failure.stage, crate::v2::ErrorStage::Cancelled);

        let mismatch = ToolError::conflict("anchor missing");
        let failure = ToolExecutionError::Recoverable(mismatch).to_v2_failure();
        assert_eq!(failure.code.as_str(), "text_mismatch");

        let fatal: ToolExecutionError = FatalToolError::new("panic", "boom").into();
        let failure = fatal.to_v2_failure();
        assert!(matches!(
            failure.detail,
            crate::v2::ErrorDetail::IoFault { .. }
        ));

        let invalid: ToolExecutionError =
            ToolError::invalid_arguments("yield_time_ms must be between 250 and 30000").into();
        let failure = invalid.to_v2_failure();
        assert_eq!(failure.stage, crate::v2::ErrorStage::ArgsDecode);
        assert_eq!(failure.code.as_str(), "field_violation");
        assert!(matches!(
            &failure.detail,
            crate::v2::ErrorDetail::FieldViolation { reason, .. }
                if reason.contains("yield_time_ms must be between 250 and 30000")
        ));
    }
}

impl ToolExecutionError {
    pub fn to_v2_failure(&self) -> crate::v2::ToolFailure {
        let failure = match self {
            Self::Fatal(error) => crate::v2::ToolFailure::new(
                crate::v2::ErrorStage::Execution,
                crate::v2::ToolErrorCode::io_fault(),
                crate::v2::ErrorDetail::IoFault {
                    reason: format!("fatal[{}]: {}", error.code, error.message),
                },
            ),
            Self::Recoverable(error) => {
                let stage = match error.kind {
                    ToolErrorKind::InvalidArguments => crate::v2::ErrorStage::ArgsDecode,
                    ToolErrorKind::Cancelled => crate::v2::ErrorStage::Cancelled,
                    ToolErrorKind::Timeout => crate::v2::ErrorStage::Timeout,
                    ToolErrorKind::PermissionDenied | ToolErrorKind::Unauthorized => {
                        crate::v2::ErrorStage::Policy
                    }
                    _ => crate::v2::ErrorStage::Execution,
                };
                let detail_path = error
                    .details
                    .as_ref()
                    .and_then(|details| details.get("path"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let code_text = error.code.as_str();

                let is_content_anchor_miss = error
                    .details
                    .as_ref()
                    .is_some_and(|details| details.get("closest_match").is_some());
                let (code, detail) = if is_content_anchor_miss {
                    (
                        crate::v2::ToolErrorCode::text_mismatch(),
                        crate::v2::ErrorDetail::TextMismatch {
                            path: detail_path,
                            reason: error.detail.clone(),
                        },
                    )
                } else if matches!(error.kind, ToolErrorKind::InvalidArguments) {
                    let field = error
                        .details
                        .as_ref()
                        .and_then(|details| details.get("field"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("arguments")
                        .to_owned();
                    (
                        crate::v2::ToolErrorCode::field_violation(),
                        crate::v2::ErrorDetail::FieldViolation {
                            field,
                            reason: error.detail.clone(),
                        },
                    )
                } else if matches!(
                    error.kind,
                    ToolErrorKind::PermissionDenied | ToolErrorKind::Unauthorized
                ) {
                    (
                        crate::v2::ToolErrorCode::policy_denied(),
                        crate::v2::ErrorDetail::PolicyDenied {
                            reason: error.detail.clone(),
                        },
                    )
                } else if code_text.contains("not_found")
                    || code_text.contains("missing")
                    || code_text.contains("is_directory")
                    || code_text.contains("no_such")
                {
                    (
                        crate::v2::ToolErrorCode::resource_missing(),
                        crate::v2::ErrorDetail::ResourceMissing {
                            path: detail_path,
                        },
                    )
                } else if code_text.contains("hash")
                    || code_text.contains("match")
                    || code_text.contains("conflict")
                {
                    (
                        crate::v2::ToolErrorCode::text_mismatch(),
                        crate::v2::ErrorDetail::TextMismatch {
                            path: detail_path,
                            reason: error.detail.clone(),
                        },
                    )
                } else if code_text.contains("outside_workspace")
                    || code_text.contains("workspace_boundary")
                {
                    (
                        crate::v2::ToolErrorCode::path_outside_workspace(),
                        crate::v2::ErrorDetail::PathOutsideWorkspace {
                            path: detail_path,
                        },
                    )
                } else if code_text.contains("sandbox") {
                    (
                        crate::v2::ToolErrorCode::sandbox_blocked(),
                        crate::v2::ErrorDetail::SandboxBlocked {
                            reason: error.detail.clone(),
                        },
                    )
                } else {
                    (
                        crate::v2::ToolErrorCode::io_fault(),
                        crate::v2::ErrorDetail::IoFault {
                            reason: format!("{code_text}: {}", error.detail),
                        },
                    )
                };
                crate::v2::ToolFailure::new(stage, code, detail)
                    .with_hint(error.hint.clone().unwrap_or_default())
            }
        };
        let retryable = match self {
            Self::Recoverable(error) => error.retryable,
            Self::Fatal(_) => false,
        };
        if retryable {
            failure.as_retryable()
        } else {
            failure
        }
    }
}
