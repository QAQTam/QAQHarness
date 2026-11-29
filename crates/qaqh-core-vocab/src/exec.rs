//! 执行会话（exec session）状态原语（自 v4.10 P5-0 起为唯一权威;原 `state.rs`
//! 精简纯化迁入，`v4.10` P5-0 冻结）。
//!
//! `yielded` 长驻命令把控制权交还模型后，状态沿 [`ExecSessionState`] 单向演进；
//! 终态（`Exited` / `Killed` / `TimedOut` / `Cancelled` / `Failed`）一旦成立
//! 不可回退，停止原因走 [`ExecStopReason`] 封闭枚举，禁止裸字符串。

use serde::{Deserialize, Serialize};

/// 执行会话生命周期状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecSessionState {
    /// 运行中（可能在后台产出增量）。
    Running,
    /// 已正常退出并携带退出码。
    Exited {
        /// 进程退出码。
        exit_code: i32,
    },
    /// 被主动停止，原因见 [`ExecStopReason`]。
    Killed {
        /// 停止原因。
        reason: ExecStopReason,
    },
    /// 超时被守护进程收编。
    TimedOut,
    /// 随回合取消而终止。
    Cancelled,
    /// 启动/运行失败（如无法 spawn）。
    Failed {
        /// 失败原因（脱敏描述）。
        reason: String,
    },
}

/// 执行会话主动停止原因（封闭枚举，禁止裸字符串）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecStopReason {
    /// 用户显式停止。
    UserStop,
    /// 所在回合被取消。
    TurnCancelled,
    /// 空闲超时回收。
    IdleTimeout,
    /// 守护进程关停。
    Shutdown,
    /// 用量配额触发回收。
    QuotaExceeded,
}
