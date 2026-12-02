#![cfg_attr(not(test), deny(unsafe_code))]

mod agent_catalog;
pub mod activity;
pub mod actors;
pub mod agent;
pub(crate) mod context_manager;
pub(crate) mod control_plane;
pub mod error;
mod gitx_host;
mod goal_host;
pub mod context_usage;
pub mod handoff;
mod handoff_fork_schedule;
mod host_impl;
pub(crate) mod interaction_broker;
pub(crate) mod interaction_ctrl;
pub(crate) mod loop_provider;
pub mod memwatch;
pub(crate) mod model_layers;
#[cfg(test)]
mod permission_reject_verify_tests;
pub mod ports;
pub mod progress;
pub(crate) mod provider_display;
pub mod provider_job;
pub(crate) mod provider_port;
pub(crate) mod provider_stream;
pub mod quota_ledger;
mod registry;
pub mod service;
pub mod session_agent;
pub mod session_hooks;
pub mod session_input;
pub(crate) mod session_interaction;
pub mod session_loop;
#[cfg(test)]
mod session_loop_tests;
mod session_meta;
pub(crate) mod session_persist;
pub(crate) mod session_sink;
pub mod session_title;
mod shell;
pub mod spill_gate;
#[cfg(test)]
mod spill_gate_tests;
mod subagent_supervisor;
mod todo_host;
pub(crate) mod tool_batch;
pub(crate) mod tool_dispatch;
pub(crate) mod tool_exec_host;
pub(crate) mod tool_execute;
mod tool_hosts;
pub mod tool_job;
pub(crate) mod tool_settlement;
pub(crate) mod tool_surface;
pub mod turn_engine;
pub(crate) mod turn_host;
pub(crate) mod turn_runtime;
pub(crate) mod turn_suspend;

pub use error::{QaqhError, QaqhResult};
pub use progress::{AttemptBlocks, ProgressSink, ProgressStream};
pub use qaqh_tools::process::exec_session::{
    ExecSessionManager, StopResult as ExecSessionStopResult,
};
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
            crate::QaqhService::init(qaqh_config::platform::data_dir())
        })
    }
}