//! QAQ-Harness 工具域（v4.14 P8-2 收拢；原 5 个 crate 的物理归宿）。
//!
//! | 模块 | 原 crate | 说明 |
//! |---|---|---|
//! | [`permission`] | `qaqh-permission` | 权限引擎 + 进程级 session/workspace/cancel 状态 |
//! | [`pty`] | `qaqh-pty` | PTY/pipe 会话后端（`qaqh-pty:` 错误前缀逐字保留） |
//! | [`file`] | `qaqh-file-tools` | 文件工具组：mutate/query/glob/grep/edit/apply_patch/journal/read_image |
//! | [`process`] | `qaqh-process-tools` | 进程工具组：exec + exec_session + process_registry |
//! | [`workspace`] | `qaqh-workspace` | 工作区门面：工具注册/授权/审计/待办/网页抓取 |
//!
//! 根级 lint 取 `deny(unsafe_code)`；[`permission`] 与 [`workspace`] 各自在模块顶部
//! 保留更严格的 `forbid(unsafe_code)`，[`pty`] 与 [`process`] 的 os 级直调（libc /
//! Job Object / 控制台事件）逐文件精确放开。
//!
//! `qaqh-tool-core` 仍是本 crate 的唯一稳定纯契约底座（`27.0.0` PTC 面），二者不合并。

#![cfg_attr(not(test), deny(unsafe_code))]

pub mod arg;
pub mod code_delta;
pub mod file;
pub mod permission;
pub mod process;
pub mod pty;
pub mod workspace;

pub use arg::{parse_arg, parse_arg_or, parse_opt};
pub use code_delta::CodeDeltaRecord;