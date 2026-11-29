//! 命令回执词表（v4.12 P6-2：自 V2 契约 crate 收敛为本 crate 自有类型）。
//!
//! 只有**本 crate 真正生产/消费**的形状留在这里：V3 控制面经
//! `PendingCommandStore` 预留 `command_id`、落终态、按落库 JSON 回放同步结果。
//! 旧 V2 的 `RingingV2*` 前缀与跨代转发（`ExistingResult`）已随 V2 契约 crate
//! 物理拆除——它们没有任何生产调用者，且把「回执」与「命令目录」两件事绑在
//! 一起。
//!
//! 落库 JSON 形状不可随意改：`command_receipts.result_json` /
//! `sync_result_json` 是既有行的事实格式，改名/改 tag 等于让老回执解不出来
//! （`row_to_existing` 会按损坏 fail-closed，即重放被永久拒绝）。

use serde::{Deserialize, Serialize};

/// 可持久化的命令执行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum CommandReceiptState {
    Accepted,
    Running,
    Succeeded,
    Failed,
    Rejected,
}

/// 精简回执状态视图（不含终态载荷）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandReceiptStatus {
    pub command_id: String,
    pub state: CommandReceiptState,
    pub payload_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// 完整回执状态视图：精简视图 + 终态载荷 + 同步结果回放。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandReceiptDetail {
    pub command_id: String,
    pub state: CommandReceiptState,
    pub payload_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub result: Option<CommandReceiptResult>,
    /// `succeeded` 且缺失 = 引擎类命令（无同步结果，不伪造）。
    pub sync_result: Option<SyncCommandResult>,
}

/// ask_user 交互的终态处置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum AskOutcome {
    Answered,
    Dismissed,
}

/// 命令的强类型终态载荷。
///
/// 只表达「ACK 丢失后客户端必须能对账」的结果；可靠事件流仍是权威来源，
/// 这里存在的意义是让幂等重放与状态轮询不必退化成对 `code`/`message` 的
/// 字符串匹配。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub enum CommandReceiptResult {
    /// ask_user 交互被持有该回执的命令处置。
    AskResolved {
        interaction_id: String,
        outcome: AskOutcome,
    },
    /// 工具权限被持有该回执的命令处置。
    PermissionResolved {
        interaction_id: String,
        approved: bool,
    },
}

/// 同步命令结果回放：ACK 丢失后重放原 `command_id` 或轮询 status 都能恢复
/// 首次执行承诺的 `result`/`operation`/`revision`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SyncCommandResult {
    pub operation: String,
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}
