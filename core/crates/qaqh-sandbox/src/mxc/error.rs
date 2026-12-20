//! Structured, sanitized errors for the MXC execution layer.
//!
//! SDK `Error::details` is never copied out (it may contain recovery
//! identifiers and raw backend context). Only the structured `code`,
//! `operation`, `native_code` plus redacted `message`/`remediation` survive.

use std::fmt;

use crate::redact_text;

/// Error codes surfaced to `qaqh-tools`. The first block mirrors the MXC SDK
/// error codes one-to-one; the second block is raised by QAQH's own policy or
/// environment validation before/around a launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MxcErrorCode {
    MalformedRequest,
    UnsupportedContainment,
    UnsupportedPhase,
    BackendUnavailable,
    MalformedId,
    StaleId,
    NotProvisioned,
    NotStarted,
    AlreadyStarted,
    AlreadyStopped,
    PolicyValidation,
    BackendError,
    InvalidRequest,
    EnvironmentInvalid,
    PathRejected,
    PolicyShapeViolation,
    SecurityWarning,
    Internal,
}

impl MxcErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MalformedRequest => "malformed_request",
            Self::UnsupportedContainment => "unsupported_containment",
            Self::UnsupportedPhase => "unsupported_phase",
            Self::BackendUnavailable => "backend_unavailable",
            Self::MalformedId => "malformed_id",
            Self::StaleId => "stale_id",
            Self::NotProvisioned => "not_provisioned",
            Self::NotStarted => "not_started",
            Self::AlreadyStarted => "already_started",
            Self::AlreadyStopped => "already_stopped",
            Self::PolicyValidation => "policy_validation",
            Self::BackendError => "backend_error",
            Self::InvalidRequest => "invalid_request",
            Self::EnvironmentInvalid => "environment_invalid",
            Self::PathRejected => "path_rejected",
            Self::PolicyShapeViolation => "policy_shape_violation",
            Self::SecurityWarning => "security_warning",
            Self::Internal => "internal",
        }
    }

    /// True for failures that mean a real launch/wait/kill against the backend
    /// failed and therefore invalidates any live enforcement proof.
    pub fn invalidates_proof(self) -> bool {
        matches!(
            self,
            Self::MalformedRequest
                | Self::UnsupportedContainment
                | Self::UnsupportedPhase
                | Self::BackendUnavailable
                | Self::MalformedId
                | Self::StaleId
                | Self::NotProvisioned
                | Self::NotStarted
                | Self::AlreadyStarted
                | Self::AlreadyStopped
                | Self::PolicyValidation
                | Self::BackendError
                | Self::SecurityWarning
                | Self::Internal
        )
    }
}

impl fmt::Display for MxcErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sanitized structured error: `code` / `operation` / `native_code` are kept as
/// structured fields, free text is redacted with the caller's secret list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MxcError {
    code: MxcErrorCode,
    operation: Option<String>,
    native_code: Option<String>,
    message: String,
    remediation: Option<String>,
}

impl MxcError {
    pub(crate) fn structured(
        code: MxcErrorCode,
        message: impl Into<String>,
        operation: Option<String>,
        native_code: Option<String>,
        remediation: Option<String>,
    ) -> Self {
        Self {
            code,
            operation,
            native_code,
            message: message.into(),
            remediation,
        }
    }

    pub fn code(&self) -> MxcErrorCode {
        self.code
    }

    pub fn operation(&self) -> Option<&str> {
        self.operation.as_deref()
    }

    pub fn native_code(&self) -> Option<&str> {
        self.native_code.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn remediation(&self) -> Option<&str> {
        self.remediation.as_deref()
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::structured(MxcErrorCode::InvalidRequest, message, None, None, None)
    }

    pub fn environment_invalid(message: impl Into<String>) -> Self {
        Self::structured(MxcErrorCode::EnvironmentInvalid, message, None, None, None)
    }

    pub fn path_rejected(message: impl Into<String>) -> Self {
        Self::structured(MxcErrorCode::PathRejected, message, None, None, None)
    }

    pub fn policy_validation(message: impl Into<String>) -> Self {
        Self::structured(MxcErrorCode::PolicyValidation, message, None, None, None)
    }

    pub fn policy_shape(message: impl Into<String>) -> Self {
        Self::structured(
            MxcErrorCode::PolicyShapeViolation,
            message,
            None,
            None,
            None,
        )
    }

    pub fn unsupported_containment(message: impl Into<String>) -> Self {
        Self::structured(
            MxcErrorCode::UnsupportedContainment,
            message,
            None,
            None,
            None,
        )
    }

    pub fn internal(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self::structured(
            MxcErrorCode::Internal,
            message,
            Some(operation.into()),
            None,
            None,
        )
    }

    pub fn security_warning(warnings: &[String]) -> Self {
        Self::structured(
            MxcErrorCode::SecurityWarning,
            format!(
                "MXC reported a security/relaxation warning; refusing to continue and revoking proof: {}",
                warnings.join(" | ")
            ),
            Some("warnings".into()),
            None,
            Some("The sandbox policy was relaxed; stop and re-run preflight before any further execution.".into()),
        )
    }

    pub(crate) fn from_io(operation: &str, error: &std::io::Error, redactions: &[String]) -> Self {
        Self::structured(
            MxcErrorCode::BackendError,
            redact_text(&error.to_string(), redactions),
            Some(operation.to_owned()),
            error.raw_os_error().map(|code| format!("0x{:08X}", code as u32)),
            None,
        )
    }

    /// One-line summary used in preflight step details.
    pub fn summary(&self) -> String {
        match (&self.operation, &self.native_code) {
            (Some(operation), Some(native)) => {
                format!("{} [{} {}]: {}", self.code, operation, native, self.message)
            }
            (Some(operation), None) => format!("{} [{}]: {}", self.code, operation, self.message),
            _ => format!("{}: {}", self.code, self.message),
        }
    }
}

impl fmt::Display for MxcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary())
    }
}

impl std::error::Error for MxcError {}

/// Warnings that indicate the policy was relaxed or learning/audit/capture
/// modes were active. Our generated policy never enables those, so any match is
/// treated as a hard failure and revokes the proof.
const SECURITY_WARNING_NEEDLES: &[&str] = &[
    "security warning",
    "permissive",
    "learning mode",
    "audit mode",
    "allow-and-record",
];

/// Case-insensitive split of MXC warnings into security-relevant and ordinary
/// operational warnings.
pub(crate) fn classify_warnings(warnings: &[String]) -> (Vec<String>, Vec<String>) {
    let mut security = Vec::new();
    let mut operational = Vec::new();
    for warning in warnings {
        let lower = warning.to_lowercase();
        if SECURITY_WARNING_NEEDLES
            .iter()
            .any(|needle| lower.contains(needle))
        {
            security.push(warning.clone());
        } else {
            operational.push(warning.clone());
        }
    }
    (security, operational)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_warnings_are_classified_separately() {
        let warnings = vec![
            "ordinary cleanup warning".to_string(),
            "*** SECURITY WARNING *** permissive learning mode is active".to_string(),
            "Learning Mode capture is enabled".to_string(),
        ];
        let (security, operational) = classify_warnings(&warnings);
        assert_eq!(security.len(), 2);
        assert_eq!(operational, vec!["ordinary cleanup warning".to_string()]);
    }

    #[test]
    fn error_summary_carries_structured_fields() {
        let error = MxcError::structured(
            MxcErrorCode::BackendError,
            "creation failed for C:\\secret-path",
            Some("CreateProcessSecurityEnvironment".into()),
            Some("0x80070003".into()),
            Some("check policy".into()),
        );
        assert_eq!(error.code(), MxcErrorCode::BackendError);
        assert_eq!(error.operation(), Some("CreateProcessSecurityEnvironment"));
        assert_eq!(error.native_code(), Some("0x80070003"));
        assert!(error.summary().contains("backend_error"));
        assert!(error.summary().contains("0x80070003"));
    }
}
