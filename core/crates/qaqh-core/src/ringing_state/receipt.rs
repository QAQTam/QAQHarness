//! 写命令回执状态词汇（与 SQLite `command_receipts.state` 列一一对应）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandReceiptState {
    Accepted,
    Running,
    Succeeded,
    Failed,
    Rejected,
}
