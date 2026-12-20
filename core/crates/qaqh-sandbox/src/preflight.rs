
#[cfg(target_os = "linux")]
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::SandboxBackend;
#[cfg(target_os = "linux")]
use crate::SandboxCapabilities;

pub(crate) mod guard;
#[cfg(test)]
mod tests;

pub use guard::{
    cached_write_isolation_verified, enforcement_proof, run_blocking, start, status,
};
use guard::state_slot;
#[cfg(not(windows))]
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
        execute_linux_preflight(run_id);
        return;
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        mark_step_running(run_id, 0);
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Warning,
            "当前平台暂未接线内核级沙箱后端，命令将以当前用户权限执行".into(),
            Some("请在受支持的 Windows 或 Linux 环境中启用内核沙箱隔离。".into()),
            0,
        );
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::None,
            false,
            false,
        );
    }
}

#[cfg(target_os = "linux")]
fn execute_linux_preflight(run_id: &str) {
    let caps = SandboxCapabilities::detect();

    mark_step_running(run_id, 0);
    let t0 = Instant::now();
    if caps.bubblewrap {
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Passed,
            format!("Bubblewrap 命名空间沙箱可用 ({})", caps.detail),
            None,
            t0.elapsed().as_millis() as u64,
        );
    } else {
        complete_step(
            run_id,
            0,
            SandboxPreflightStepStatus::Warning,
            format!("Bubblewrap 不可用: {}", caps.detail),
            Some("建议安装 bubblewrap 并开启非特权用户命名空间 (kernel.unprivileged_userns_clone=1)。".into()),
            t0.elapsed().as_millis() as u64,
        );
    }

    mark_step_running(run_id, 1);
    let t1 = Instant::now();
    if caps.landlock {
        complete_step(
            run_id,
            1,
            SandboxPreflightStepStatus::Passed,
            "内核 Landlock LSM 已启用".into(),
            None,
            t1.elapsed().as_millis() as u64,
        );
    } else {
        complete_step(
            run_id,
            1,
            SandboxPreflightStepStatus::Warning,
            "内核未启用 Landlock LSM".into(),
            Some("请在内核启动参数 security= 中包含 landlock。".into()),
            t1.elapsed().as_millis() as u64,
        );
    }

    mark_step_running(run_id, 2);
    let t2 = Instant::now();
    if caps.seccomp {
        complete_step(
            run_id,
            2,
            SandboxPreflightStepStatus::Passed,
            "Seccomp-BPF 系统调用过滤可用".into(),
            None,
            t2.elapsed().as_millis() as u64,
        );
    } else {
        complete_step(
            run_id,
            2,
            SandboxPreflightStepStatus::Failed,
            "Seccomp-BPF 不可用".into(),
            Some("请启用 Linux 内核 CONFIG_SECCOMP_FILTER。".into()),
            t2.elapsed().as_millis() as u64,
        );
    }

    let state = if caps.filesystem_write_isolation {
        SandboxPreflightState::Completed
    } else {
        SandboxPreflightState::Failed
    };
    finish_run(
        run_id,
        state,
        caps.backend,
        caps.filesystem_write_isolation,
        caps.network_isolation,
    );
}
