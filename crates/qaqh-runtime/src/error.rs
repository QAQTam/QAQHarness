
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectionCode {

    TurnActive,

    TurnNotFound,

    GoalExists,

    NoGoal,
}

impl RejectionCode {
    pub const fn code(self) -> &'static str {
        match self {
            Self::TurnActive => "turn_active",
            Self::TurnNotFound => "turn_not_found",
            Self::GoalExists => "goal_exists",
            Self::NoGoal => "no_goal",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum QaqhError {
    #[error("unknown method: {method}")]
    UnknownMethod { method: String },

    #[error("invalid params for {method}: {detail}")]
    InvalidParams { method: String, detail: String },

    #[error("FORBIDDEN: {message}")]
    Forbidden { message: String },

    #[error("{message}")]
    NotFound { message: String },

    #[error("{message}")]
    Invalid { message: String },

    #[error("{message}")]
    Conflict { message: String },

    #[error("{}: {message}", .code.code())]
    Rejected {
        code: RejectionCode,
        message: String,
    },

    #[error("{context}: {message}")]
    Context {
        context: &'static str,
        message: String,
    },

    #[error("{what} unavailable")]
    Unavailable { what: &'static str },

    #[error("{op} {path}: {source}")]
    Io {
        op: &'static str,
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("serialize {what}: {source}")]
    Serialize {
        what: &'static str,
        #[source]
        source: serde_json::Error,
    },
}

impl QaqhError {

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound {
            message: message.into(),
        }
    }

    pub fn rejected(code: RejectionCode, message: impl Into<String>) -> Self {
        Self::Rejected {
            code,
            message: message.into(),
        }
    }

    pub fn message(error: impl std::fmt::Display) -> Self {
        Self::Invalid {
            message: error.to_string(),
        }
    }

    pub fn context(context: &'static str, error: impl std::fmt::Display) -> Self {
        Self::Context {
            context,
            message: error.to_string(),
        }
    }

    pub fn serialize(what: &'static str, source: serde_json::Error) -> Self {
        Self::Serialize { what, source }
    }

    pub fn to_value<T: serde::Serialize>(what: &'static str, value: T) -> QaqhResult<Value> {
        serde_json::to_value(value).map_err(|source| Self::serialize(what, source))
    }

    pub fn is_forbidden(&self) -> bool {
        matches!(self, Self::Forbidden { .. })
    }
}

pub type QaqhResult<T> = Result<T, QaqhError>;

impl From<String> for QaqhError {
    fn from(message: String) -> Self {
        Self::Invalid { message }
    }
}

impl From<&str> for QaqhError {
    fn from(message: &str) -> Self {
        Self::Invalid {
            message: message.to_string(),
        }
    }
}

impl From<crate::agent_catalog::AgentCatalogError> for QaqhError {
    fn from(error: crate::agent_catalog::AgentCatalogError) -> Self {
        Self::message(error)
    }
}

impl From<QaqhError> for String {
    fn from(error: QaqhError) -> Self {
        error.to_string()
    }
}

#[cfg(test)]
impl PartialEq for QaqhError {
    fn eq(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.to_string() == other.to_string()
    }
}
