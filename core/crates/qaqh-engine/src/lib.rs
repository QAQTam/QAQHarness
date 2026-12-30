#![cfg_attr(not(test), deny(unsafe_code))]

pub mod activity;
pub mod actors;
pub mod agent;
pub(crate) mod context_compact;
pub(crate) mod context_manager;
#[cfg(test)]
mod context_truth_tests;
pub(crate) mod control_plane;
pub mod error;
#[cfg(feature = "gitx")]
mod gitx_host;
mod goal_host;
pub mod context_usage;
pub mod handoff;
mod handoff_fork_schedule;
pub(crate) mod host_impl;

#[doc(hidden)]
pub use host_impl::RuntimeTaskBoardSnapshot;
pub mod host_tools;
pub(crate) mod interaction_broker;
pub(crate) mod interaction_ctrl;
pub(crate) mod loop_provider;
pub(crate) mod model_layers;
pub mod official_web;
#[cfg(test)]
mod permission_reject_verify_tests;
pub mod ports;
pub mod progress;
pub(crate) mod ptc_host;
#[cfg(all(test, feature = "ptc"))]
mod ptc_host_tests;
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
#[cfg(feature = "local-exec")]
pub mod spill_gate;
#[cfg(all(test, feature = "local-exec"))]
mod spill_gate_tests;
pub(crate) mod team;
mod todo_host;
pub(crate) mod tool_batch;
pub(crate) mod tool_discovery;
pub(crate) mod tool_interaction_host;
pub(crate) mod tool_dispatch;
#[cfg(feature = "local-exec")]
pub(crate) mod tool_exec_host;
pub(crate) mod tool_execute;
mod tool_hosts;
pub mod tool_job;
pub mod tool_registration;
pub(crate) mod tool_settlement;
pub(crate) mod tool_surface;
pub mod turn_engine;
pub(crate) mod turn_host;
pub(crate) mod turn_runtime;
pub(crate) mod turn_suspend;

pub use error::{QaqhError, QaqhResult};
pub use progress::{AttemptBlocks, ProgressSink, ProgressStream};
#[cfg(feature = "local-exec")]
pub use qaqh_tool_exec::exec_session::{
    ExecSessionManager, StopResult as ExecSessionStopResult,
};
#[cfg(not(feature = "local-exec"))]
pub use exec_disabled::{ExecSessionManager, ExecSessionStopResult};

#[cfg(not(feature = "local-exec"))]
mod exec_disabled {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ExecSessionStopResult {
        StopRequested,
        AlreadyFinished,
        NotFound,
    }

    #[derive(Debug, Default)]
    pub struct ExecSessionManager;

    impl ExecSessionManager {
        pub fn new() -> Self {
            Self
        }
        pub fn shutdown(&self) {}
        pub fn shutdown_session(&self, _session_id: &str) -> Result<usize, String> {
            Ok(0)
        }
        pub fn owner_session_id(&self, _id: &qaqh_tool_core::ExecSessionId) -> Option<String> {
            None
        }
        pub fn session_unconfined(
            &self,
            _owner_session_id: &str,
            _id: &qaqh_tool_core::ExecSessionId,
        ) -> Option<bool> {
            None
        }
        pub fn stop(
            &self,
            _owner_session_id: &str,
            _id: &qaqh_tool_core::ExecSessionId,
            _reason: qaqh_protocol::ExecStopReason,
        ) -> ExecSessionStopResult {
            ExecSessionStopResult::NotFound
        }
    }
}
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
            crate::QaqhService::init(qaqh_config_schema::platform::data_dir())
        })
    }
}
