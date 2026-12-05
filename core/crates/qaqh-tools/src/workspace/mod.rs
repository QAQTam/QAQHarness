
#![cfg_attr(not(test), forbid(unsafe_code))]
pub use crate::file::confirm_apply;
pub use crate::file::copy_range;
pub use crate::permission::conflict;
pub use crate::file::grep_tool;
pub use crate::file::pending;
#[cfg(feature = "local-exec")]
pub use crate::process::exec;

pub use crate::file::apply_patch;
pub use crate::file::apply_patch_engine;

pub use crate::file::arg_estimate;
pub mod authorization;
pub mod compact_anchors;
pub use crate::file::edit;
pub mod execution;
mod execution_audit;
pub use crate::file::file_glob;
pub use crate::file::file_mutate;
pub use crate::file::file_query;

pub use crate::file::file_shared;
pub use crate::file::file_state;

pub use crate::file::read_image;
pub use crate::file::support::{json_err, json_err_string, json_ok};
pub mod runtime;
mod safety;
pub mod skill;

pub mod tool_api;

pub use qaqh_tool_core::v2 as tool_core_v2;
mod web;
pub mod v2;

pub mod ask_user;

pub mod todo;

pub mod visualize;

pub use crate::permission::workspace;
#[cfg(feature = "local-exec")]
pub use crate::process::process_registry;

pub mod registration;

pub mod manager;
pub mod official_web;

pub use crate::permission::permission;

pub mod audit;

pub use crate::file::journal;

#[cfg(feature = "local-exec")]
#[cfg(feature = "local-exec")]
pub use exec::{bootstrap as bootstrap_exec_shell, register_shell as register_exec_shell};
pub use manager::ToolManager;

pub use manager::catalog::project_tool_catalog;

pub use authorization::{
    Admission, ApprovalError, AuthorizedToolCall, PermissionChallenge, ToolInvocation,
    TrustedFolderStore, admit, admit_with_context, load_persisted_trusted_folders,
};
pub use permission::{
    PermissionDecision, PermissionLevel, PermissionRisk, ToolCategory, TrustedFolderSet,
    classify_risk, extract_target_paths_in, is_self_administration_path, normalize_lexically,
    patch_target_paths, path_within_dir, resolve_target_path, resolve_target_path_in,
};
pub use safety::SafetyVerdict;

pub fn now_utc8() -> String {
    qaqh_config::platform::now_utc8()
}

pub use qaqh_tool_core::ToolRisk;

pub use qaqh_tool_core::JsonArgs;

pub use qaqh_tool_core::{ToolImage, ToolOutputPayload};
pub use qaqh_tool_core::tool_payload::ToolStatus;

pub use qaqh_tool_core::{
    EXEC_PROGRESS_CHANNEL_CAPACITY, ExecOutputStream, ExecProgressEvent, ExecProgressSender,
    ExecProgressTotals, bounded_exec_progress_channel,
};

pub use qaqh_tool_core::ToolEffect;

#[derive(Debug, Clone)]
pub enum WorkspaceToolError {

    ManagerUnavailable,

    UnknownTool { name: String },

    SessionMismatch,

    PermissionDenied { reason: String },

    Cancelled,

    InvalidArgs { message: String },

    Io {
        tool: String,
        path: String,
        message: String,
    },

    ResourceMismatch,

    RuntimeNotInitialized,

    AuditUnavailable { message: String },

    AuditQuarantined { message: String },

    ToolSpecific {
        tool: String,
        code: String,
        message: String,
    },

    Partial { message: String },

    Internal { message: String },
}

impl std::fmt::Display for WorkspaceToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ManagerUnavailable => {
                write!(
                    f,
                    "[ERROR] tool manager unavailable — poisoned or not initialised"
                )
            }
            Self::UnknownTool { name } => {
                write!(f, "[ERROR] Unknown tool: {name}")
            }
            Self::SessionMismatch => {
                write!(
                    f,
                    "[ERROR] session mismatch — authorization doesn't match active session"
                )
            }
            Self::PermissionDenied { reason } => {
                write!(f, "[PERMISSION_REQUIRED] {reason}")
            }
            Self::Cancelled => {
                write!(f, "[CANCELLED]")
            }
            Self::InvalidArgs { message } => {
                write!(f, "[ERROR] invalid arguments: {message}")
            }
            Self::Io {
                tool,
                path,
                message,
            } => {
                write!(f, "[ERROR] {tool}: {path} — {message}")
            }
            Self::ResourceMismatch => {
                write!(
                    f,
                    "[ERROR] Resource mismatch — tool invocation targets different resources than authorized"
                )
            }
            Self::RuntimeNotInitialized => {
                write!(
                    f,
                    "[ERROR] Tool execution requires an initialized runtime context — call set_context() first"
                )
            }
            Self::AuditUnavailable { message } => {
                write!(f, "[ERROR] audit unavailable: {message}")
            }
            Self::AuditQuarantined { message } => {
                write!(f, "[ERROR] audit quarantined: {message}")
            }
            Self::ToolSpecific {
                tool,
                code,
                message,
            } => {
                write!(f, "[ERROR] {tool}: {code} — {message}")
            }
            Self::Partial { message } => {
                write!(f, "[PARTIAL] {message}")
            }
            Self::Internal { message } => {
                write!(f, "[ERROR] {message}")
            }
        }
    }
}

impl WorkspaceToolError {

    pub fn code(&self) -> &'static str {
        match self {
            Self::ManagerUnavailable => "manager_unavailable",
            Self::UnknownTool { .. } => "unknown_tool",
            Self::SessionMismatch => "session_mismatch",
            Self::PermissionDenied { .. } => "permission_denied",
            Self::Cancelled => "cancelled",
            Self::InvalidArgs { .. } => "invalid_arguments",
            Self::Io { .. } => "io_error",
            Self::ResourceMismatch => "resource_mismatch",
            Self::RuntimeNotInitialized => "runtime_not_initialized",
            Self::AuditUnavailable { .. } => "audit_unavailable",
            Self::AuditQuarantined { .. } => "audit_quarantined",
            Self::ToolSpecific { .. } => "tool_error",
            Self::Partial { .. } => "partial",
            Self::Internal { .. } => "internal_error",
        }
    }

    pub fn into_result(self) -> ToolOutputPayload {
        let message = self.to_string();
        let code = self.code();
        let (retryable, hint) = match &self {
            Self::ManagerUnavailable => (true, None),
            Self::UnknownTool { .. } => (false, None),
            Self::SessionMismatch => (false, None),
            Self::PermissionDenied { .. } => (false, None),
            Self::Cancelled => (false, None),
            Self::InvalidArgs { .. } => (false, None),
            Self::Io { .. } => (false, None),
            Self::ResourceMismatch => (false, None),
            Self::RuntimeNotInitialized => (false, None),
            Self::AuditUnavailable { .. } => (false, None),
            Self::AuditQuarantined { .. } => (false, None),
            Self::ToolSpecific { .. } => (false, None),
            Self::Partial { .. } => (false, None),
            Self::Internal { .. } => (true, None),
        };
        ToolOutputPayload::error_with(code, message, retryable, hint.map(str::to_string))
    }
}

pub fn parse_arg(args: &str, key: &str) -> String {
    crate::arg::parse_arg(args, key).unwrap_or_default()
}

pub fn parse_arg_or(args: &str, key: &str, default: &str) -> String {
    crate::arg::parse_arg_or(args, key, default)
}

pub fn parse_opt(args: &str, key: &str) -> Option<String> {
    crate::arg::parse_arg(args, key)
}

#[cfg(test)]
mod schema_spot_check;
