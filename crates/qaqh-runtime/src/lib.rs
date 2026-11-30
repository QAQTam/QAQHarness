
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

pub(crate) fn generate_ulid() -> String {
    ulid::Ulid::generate().to_string()
}

#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::OnceLock;

    pub(crate) static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    static ISOLATED_ROOT: OnceLock<tempfile::TempDir> = OnceLock::new();
    static ISOLATED_SERVICE: OnceLock<crate::QaqhService> = OnceLock::new();

    pub(crate) fn isolated_service(
        _guard: &tokio::sync::MutexGuard<'_, ()>,
    ) -> &'static crate::QaqhService {
        ISOLATED_SERVICE.get_or_init(|| {
            let tmp = ISOLATED_ROOT.get_or_init(|| {
                let tmp = tempfile::tempdir().expect("isolated data root tempdir");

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
