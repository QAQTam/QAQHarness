
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecSessionState {

    Running,

    Exited {

        exit_code: i32,
    },

    Killed {

        reason: ExecStopReason,
    },

    TimedOut,

    Cancelled,

    Failed {

        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecStopReason {

    UserStop,

    TurnCancelled,

    IdleTimeout,

    Shutdown,

    QuotaExceeded,
}
