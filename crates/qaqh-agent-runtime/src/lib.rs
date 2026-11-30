
#![cfg_attr(not(test), forbid(unsafe_code))]

pub(crate) mod context_manager;
pub(crate) mod control_plane;
pub(crate) mod interaction_broker;
pub(crate) mod interaction_ctrl;
pub(crate) mod turn_host;
pub(crate) mod turn_runtime;
pub(crate) mod turn_suspend;
pub(crate) mod loop_provider;
pub(crate) mod model_layers;
pub mod turn_engine;
pub mod ports;
pub mod provider_job;
pub(crate) mod provider_display;
pub(crate) mod provider_port;
pub(crate) mod provider_stream;
pub(crate) mod tool_execute;
pub(crate) mod tool_settlement;
pub mod session_input;
pub(crate) mod session_sink;

pub mod agent;
pub mod handoff;
#[cfg(test)]
mod permission_reject_verify_tests;
pub mod progress;
pub mod quota_ledger;
pub mod session_agent;
pub mod session_hooks;
pub mod session_loop;

pub(crate) mod session_persist;

pub(crate) mod session_interaction;
#[cfg(test)]
mod session_loop_tests;
pub mod session_title;

pub mod spill_gate;
#[cfg(test)]
mod spill_gate_tests;
pub(crate) mod tool_batch;
pub(crate) mod tool_dispatch;
pub(crate) mod tool_exec_host;
pub mod tool_job;
pub(crate) mod tool_surface;

pub use progress::{AttemptBlocks, ProgressSink, ProgressStream};
pub use qaqh_process_tools::exec_session::{
    ExecSessionManager, StopResult as ExecSessionStopResult,
};
