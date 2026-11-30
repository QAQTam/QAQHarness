
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpErrorKind {

    Disabled,

    ConnectFailed,

    ConnectTimeout,

    ServerCrashed,

    Protocol,

    ToolError,

    Timeout,

    Cancelled,

    Busy,

    NotFound,

    Shutdown,
}

impl McpErrorKind {

    pub fn code(self) -> &'static str {
        match self {
            Self::Disabled => "mcp_disabled",
            Self::ConnectFailed => "mcp_connect_failed",
            Self::ConnectTimeout => "mcp_connect_timeout",
            Self::ServerCrashed => "mcp_server_crashed",
            Self::Protocol => "mcp_protocol_error",
            Self::ToolError => "mcp_tool_error",
            Self::Timeout => "mcp_timeout",
            Self::Cancelled => "mcp_cancelled",
            Self::Busy => "mcp_busy",
            Self::NotFound => "mcp_not_found",
            Self::Shutdown => "mcp_shutdown",
        }
    }
}

impl fmt::Display for McpErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

#[derive(Debug, Clone)]
pub struct McpError {

    pub kind: McpErrorKind,

    pub message: String,
}

impl McpError {

    pub fn new(kind: McpErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        self.kind.code()
    }
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message)
    }
}

impl std::error::Error for McpError {}
