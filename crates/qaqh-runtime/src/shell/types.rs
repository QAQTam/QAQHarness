//! 用户 shell 面的 wire DTO（v4.12 P6-2 自 `ringing/service_methods.rs` 收敛）。
//!
//! 只有生命周期三条：`open` / `close` / `list`。刻意**没有**
//! `shell.write` / `shell.resize` / `shell.output`——那三样走数据面
//! （ADR-0028 D3 硬约束），做成 RPC 等于给终端再造一套请求-回执-游标语义。

use serde::{Deserialize, Serialize};
#[cfg(feature = "ts")]
use ts_rs::TS;

/// `shell.open`：几何、目录，外加一个**闭集壳名**（`pwsh`/`bash`/`cmd`/…，词表与
/// exec 模型面的 `shell=` 参数同源，argv 由 daemon 端解析；这不是"客户端传可执行
/// 文件"——客户端传不进路径，见 §D4 修订）。**owner 由 daemon 从 lease 反查**
/// （`lease_store.rs instance_for_session`），不许出现在 params 里 —— `authz.rs`
/// 的纪律是"绝不采信客户端自报字段"。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ShellOpenParams {
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cols: Option<u16>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rows: Option<u16>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cwd: Option<String>,
    /// 闭集壳名（`None` = daemon 默认登录壳）。非法名在注册表当场拒绝，
    /// 不落回默认壳。
    #[cfg_attr(feature = "ts", ts(optional))]
    pub shell: Option<String>,
}

/// 一条用户 shell 的可见状态。`output_offset` 是原始字节水位，即数据面 `attach`
/// 时 `from_offset` 的上界（**不是** `SessionEventFrame.seq` 那套会话游标）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ShellView {
    pub id: String,
    pub pid: u32,
    pub shell: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub output_offset: u64,
}

/// 权威形状只有一处：注册表的 [`crate::shell::ShellInfo`] → wire 的 `ShellView`。
impl From<crate::shell::ShellInfo> for ShellView {
    fn from(info: crate::shell::ShellInfo) -> Self {
        Self {
            id: info.id,
            pid: info.pid,
            shell: info.shell,
            cwd: info.cwd,
            cols: info.cols,
            rows: info.rows,
            alive: info.alive,
            output_offset: info.output_offset,
        }
    }
}

/// 终止原因回显给调用方（`closed` / `idle_reaped` / `owner_revoked` /
/// `daemon_shutdown` / `child_exited`）；断联**不是**一种原因（ADR-0028 D5）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ShellCloseResult {
    pub shell_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS), ts(export, export_to = "qaqh/"))]
pub struct ShellListResult {
    pub shells: Vec<ShellView>,
}
