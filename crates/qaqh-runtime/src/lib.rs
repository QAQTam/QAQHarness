//! `qaqh-runtime` — daemon 侧运行时装配与 RPC 服务面。
//!
//! | 模块 | 职责 |
//! |---|---|
//! | `registry/` | agent 生命周期登记表（spawn / close / 配额 / 父子树） |
//! | `host_impl` | `qaqh-subagent` 三个宿主 trait 的进程内实现 |
//! | `service/` + `ringing/service_methods` | `QaqhService` 与强类型 RPC 分发 |
//!
//! Agent execution lives in `qaqh-agent-runtime`; Ringing transport state lives
//! in `qaqh-ringing-runtime`. This crate keeps service assembly and RPC handlers.

// 全 crate 禁 unsafe；仅两处「启动期 PATH 改写」与「malloc_trim 归还堆页」
// 例外，各自带 SAFETY 注释并就地 `#[allow(unsafe_code)]`。
#![cfg_attr(not(test), deny(unsafe_code))]

mod agent_catalog;
pub mod activity;
pub mod actors;
pub mod error;
mod gitx_host;
mod goal_host;
mod handoff_fork_schedule;
mod host_impl;
mod registry;
pub mod service;
mod session_meta;
mod todo_host;
mod subagent_supervisor;
mod shell;
mod tool_hosts;

pub use error::{QaqhError, QaqhResult};
pub use registry::{AgentRegistry, cache_system_path, detect_os_info, detect_shell};
pub use service::QaqhService;
pub use shell::{
    ShellAttach, ShellCloseResult, ShellFrame, ShellInfo, ShellListResult, ShellOpen,
    ShellOpenParams, ShellRegistry, ShellStopReason, ShellView,
};

/// ULID（Crockford base32，26 字符）生成——原公共契约 crate `ulid` 模块同款
/// 路径（`Ulid::generate()`），v4.10 P5-4 随契约清零内化为运行时基础工具。
pub(crate) fn generate_ulid() -> String {
    ulid::Ulid::generate().to_string()
}

#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::OnceLock;

    /// 进程级环境变量（`QAQH_DATA_DIR` / `HOME` / `USERPROFILE`）互斥锁。
    /// 同一 `--lib` 二进制内的 `service.rs`、`service_methods.rs`、
    /// `registry/tests.rs` 与 `shell_lock_tests.rs` 共用此锁，消除并发
    /// `set_var`/`var_os` 数据竞争与 tempdir 互踩。
    pub(crate) static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    static ISOLATED_ROOT: OnceLock<tempfile::TempDir> = OnceLock::new();
    static ISOLATED_SERVICE: OnceLock<crate::QaqhService> = OnceLock::new();

    /// 在持有 [`ENV_LOCK`] 的前提下初始化/获取进程共享的隔离 [`QaqhService`]。
    pub(crate) fn isolated_service(
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> &'static crate::QaqhService {
        ISOLATED_SERVICE.get_or_init(|| {
            let tmp = ISOLATED_ROOT.get_or_init(|| {
                let tmp = tempfile::tempdir().expect("isolated data root tempdir");
                // SAFETY: 调用方已持 ENV_LOCK，且 OnceLock 初始化窗口内单次设置。
                #[allow(unsafe_code)]
                unsafe {
                    std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
                    std::env::set_var("HOME", tmp.path());
                    std::env::set_var("USERPROFILE", tmp.path());
                }
                tmp
            });
            let _ = tmp;
            crate::QaqhService::init(qaqh_types::platform::data_dir())
        })
    }
}
