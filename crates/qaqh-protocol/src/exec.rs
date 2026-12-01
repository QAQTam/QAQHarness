//! 后台执行会话（exec session）的线缆状态枚举。
//!
//! 状态机语义与 `qaqh-tools` 的进程域一一对应：这里只投影**对前端可见**的终态，
//! 不携带 pid、fd 等后端内部锚点（`ADR-0042` 铁律 7）。

use serde::{Deserialize, Serialize};

/// 后台执行会话状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecSessionState {
    /// 正在运行。
    Running,
    /// 已正常退出。
    Exited {
        /// 进程退出码（负值表示被信号终止）。
        exit_code: i32,
    },
    /// 被主动终止。
    Killed {
        /// 终止原因。
        reason: ExecStopReason,
    },
    /// 超时终止。
    TimedOut,
    /// 回合取消导致终止。
    Cancelled,
    /// 启动或运行期失败。
    Failed {
        /// 失败描述（面向用户的可读文案）。
        reason: String,
    },
}

/// 执行会话被终止的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecStopReason {
    /// 用户显式停止。
    UserStop,
    /// 所在回合被取消。
    TurnCancelled,
    /// 空闲超时。
    IdleTimeout,
    /// 守护进程停机。
    Shutdown,
    /// 超出资源配额。
    QuotaExceeded,
}