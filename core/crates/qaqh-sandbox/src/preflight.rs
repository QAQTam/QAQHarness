
use serde::{Deserialize, Serialize};

use crate::SandboxBackend;

pub(crate) mod guard;
#[cfg(test)]
mod tests;

pub use guard::{
    cached_write_isolation_verified, enforcement_proof, is_interactive_session, run_blocking,
    start, start_auto_if_interactive, status,
};
use guard::state_slot;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
use guard::finish_run;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPreflightState {
    Idle,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPreflightStepStatus {
    Pending,
    Running,
    Passed,
    Warning,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPreflightStep {
    pub id: String,
    pub label: String,
    pub status: SandboxPreflightStepStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPreflightReport {
    pub run_id: String,
    pub state: SandboxPreflightState,
    pub platform: String,
    pub effective_backend: SandboxBackend,
    pub filesystem_write_enforced: bool,
    pub network_isolation_enforced: bool,
    pub pty_supported: bool,
    pub elevated: bool,
    pub progress_percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_step_id: Option<String>,
    pub steps: Vec<SandboxPreflightStep>,
    pub remediations: Vec<String>,
    pub started_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
}

pub(crate) fn mark_step_running(run_id: &str, idx: usize) {
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    let total = guard.steps.len().max(1);
    if let Some(step) = guard.steps.get_mut(idx) {
        step.status = SandboxPreflightStepStatus::Running;
        guard.current_step_id = Some(step.id.clone());
    }
    guard.progress_percent = ((idx * 100) / total) as u8;
}

pub(crate) fn complete_step(
    run_id: &str,
    idx: usize,
    status: SandboxPreflightStepStatus,
    detail: String,
    remediation: Option<String>,
    duration_ms: u64,
) {
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    let total = guard.steps.len().max(1);
    if let Some(step) = guard.steps.get_mut(idx) {
        step.status = status;
        step.detail = detail;
        step.remediation = remediation.clone();
        step.duration_ms = Some(duration_ms);
    }
    if let Some(rem) = remediation
        && !rem.is_empty()
        && !guard.remediations.contains(&rem)
    {
        guard.remediations.push(rem);
    }
    guard.progress_percent = (((idx + 1) * 100) / total).min(100) as u8;
    guard.current_step_id = guard.steps.get(idx + 1).map(|s| s.id.clone());
}

fn execute_preflight_run(run_id: &str) {
    #[cfg(windows)]
    {
        crate::mxc::preflight::run(run_id);
        return;
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::preflight::run(run_id);
        return;
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos::preflight::run(run_id);
        return;
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        mark_step_running(run_id, 0);
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Failed,
            "当前平台沙箱后端暂不可用（Fail-Closed）；不会签发隔离证明，也不会静默裸跑".into(),
            Some("请在受支持的 Windows 或 Linux 环境中启用内核沙箱隔离；若需在沙箱外执行，必须显式提权并逐条审批。".into()),
            0,
        );
        finish_run(
            run_id,
            SandboxPreflightState::Failed,
            SandboxBackend::None,
            false,
            false,
        );
    }
}
