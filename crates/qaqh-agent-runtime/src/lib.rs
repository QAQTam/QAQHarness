//! Single-session agent runtime: 纯内存 Effect 状态机 + 4 窄 Trait + 薄驱动器
//! (v4.10 P5-2 拓扑;工具波次/派发与持久化支撑件保留原模块)。
//!
//! `session_loop` 保留对外控制句柄签名(供 `qaqh-runtime` 调用,零破坏下一棒);
//! `loop_sm` 是唯一决策面,`loop_driver`/`loop_provider` 是薄执行器,
//! `ports` 是 ProviderPort/ToolExecutor/InteractionPort/SessionSink 四接缝。

#![cfg_attr(not(test), forbid(unsafe_code))]

pub(crate) mod interaction_ctrl;
pub(crate) mod loop_driver;
pub(crate) mod loop_provider;
pub mod loop_sm;
pub mod ports;
pub mod provider_job;
pub(crate) mod provider_display;
pub(crate) mod provider_port;
pub(crate) mod provider_stream;
pub(crate) mod tool_execute;
pub(crate) mod tool_settlement;
pub(crate) mod session_input;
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
/// v4.5.1 任务1:回合收口持久化失败 Fail-Closed 支撑件(独立子模块)。
pub(crate) mod session_persist;
/// v4.6 P3-0:回合交互落库与阶段流转 Fail-Closed 支撑件(独立子模块)。
pub(crate) mod session_interaction;
#[cfg(test)]
mod session_loop_tests;
pub mod session_title;
/// v4.6 P3-1:ADR-0035 exec 洪峰模型消费面泄洪闸(独立子模块)。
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
