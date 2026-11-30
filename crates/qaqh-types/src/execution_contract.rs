
use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ExecSessionId(pub String);

impl ExecSessionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_valid(text: &str) -> bool {
        let body = text.strip_prefix("execs_").unwrap_or(text);

        body.len() == 26
            && body.bytes().all(|byte| {
                byte.is_ascii_digit()
                    || matches!(byte, b'A'..=b'H' | b'J'..=b'N' | b'P'..=b'T' | b'V'..=b'Z')
            })
    }
}

impl AsRef<str> for ExecSessionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Display for ExecSessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ContentHash(pub String);

impl ContentHash {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionContentRef(pub ContentHash);

impl SessionContentRef {
    pub fn new(hash: ContentHash) -> Self {
        Self(hash)
    }

    pub fn hash(&self) -> &ContentHash {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct SessionToolError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_ref: Option<SessionContentRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolCallOutcome {
    Completed,

    Yielded {
        exec_session_id: ExecSessionId,
    },
    Failed {
        error: SessionToolError,
    },
    Cancelled {
        reason: ToolCancellationReason,
    },
    Interrupted {
        reason: ToolInterruptionReason,
    },
}

impl ToolCallOutcome {

    pub fn is_success(&self) -> bool {
        matches!(
            self,
            ToolCallOutcome::Completed | ToolCallOutcome::Yielded { .. }
        )
    }

    pub fn exec_session_id(&self) -> Option<&ExecSessionId> {
        match self {
            ToolCallOutcome::Yielded { exec_session_id } => Some(exec_session_id),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ToolCancellationReason {

    TurnCancel,

    InteractionDismissed,

    SessionShutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ToolInterruptionReason {

    DaemonRestart,

    LostExecution,

    LegacyStateUnknown,

    ExecutionUnconfirmed,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_session_id_validates_ulid_body() {
        let id = ExecSessionId::new("execs_01ARZ3NDEKTSV4RRFFQ69G5FAV");
        assert!(ExecSessionId::is_valid(id.as_str()));
        assert!(ExecSessionId::is_valid("01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(!ExecSessionId::is_valid("execs_0"));
        assert!(!ExecSessionId::is_valid("execs_IOLU0194NOTULIDCHARS"));

        assert!(!ExecSessionId::is_valid("execs_IOLU0194NOTULIDCHARSXXX"));
    }

    #[test]
    fn outcome_wire_shape_is_tagged_union() {
        let yielded = ToolCallOutcome::Yielded {
            exec_session_id: ExecSessionId::new("execs_01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        };
        let value = serde_json::to_value(&yielded).unwrap();
        assert_eq!(value["kind"], "yielded");
        assert_eq!(value["exec_session_id"], "execs_01ARZ3NDEKTSV4RRFFQ69G5FAV");

        let failed = ToolCallOutcome::Failed {
            error: SessionToolError {
                code: "exit_nonzero".into(),
                message: "exit code 1".into(),
                retryable: false,
                details_ref: None,
            },
        };
        let value = serde_json::to_value(&failed).unwrap();
        assert_eq!(value["kind"], "failed");
        assert_eq!(value["error"]["code"], "exit_nonzero");

        let completed = ToolCallOutcome::Completed;
        let value = serde_json::to_value(&completed).unwrap();
        assert_eq!(value, serde_json::json!({"kind": "completed"}));
    }

    #[test]
    fn session_content_ref_is_transparent_on_wire() {
        let value =
            serde_json::to_value(&SessionContentRef::new(ContentHash::new("sha256:abcd"))).unwrap();
        assert_eq!(value, serde_json::json!("sha256:abcd"));
    }
}
