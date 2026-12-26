//! `preflight` 的状态机与隔离证明签发（B1 / P0-8）。
//!
//! 本文件是 `preflight` 的新子模块：持有进程级预检状态、缓存值与
//! [`crate::EnforcementProof`] 的签发生命周期；`preflight.rs` 只保留探针执行
//! 与报告类型，并通过 `pub use` 暴露原有公共 API。

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{SandboxBackend, SandboxCapabilities};

use super::{
    SandboxPreflightReport, SandboxPreflightState, SandboxPreflightStep,
    SandboxPreflightStepStatus,
};

static PREFLIGHT_STATE: OnceLock<Mutex<SandboxPreflightReport>> = OnceLock::new();
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

static CACHED_WRITE_ISOLATION: AtomicU8 = AtomicU8::new(0);

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn initial_steps() -> Vec<SandboxPreflightStep> {
    #[cfg(windows)]
    {
        return crate::mxc::preflight::initial_steps();
    }
    #[cfg(target_os = "linux")]
    {
        return crate::linux::preflight::initial_steps();
    }
    #[cfg(target_os = "macos")]
    {
        return crate::macos::preflight::initial_steps();
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        vec![SandboxPreflightStep {
            id: "platform_support".into(),
            label: "平台沙箱后端检查".into(),
            status: SandboxPreflightStepStatus::Pending,
            detail: "等待检测当前操作系统沙箱能力".into(),
            remediation: None,
            required: false,
            duration_ms: None,
        }]
    }
}

fn new_idle_report() -> SandboxPreflightReport {
    let caps = SandboxCapabilities::detect();
    SandboxPreflightReport {
        run_id: "preflight_0".into(),
        state: SandboxPreflightState::Idle,
        platform: caps.platform_str().to_string(),
        effective_backend: caps.backend,
        filesystem_write_enforced: caps.filesystem_write_isolation,
        network_isolation_enforced: caps.network_isolation,
        pty_supported: false,
        elevated: is_process_elevated(),
        progress_percent: 0,
        current_step_id: None,
        steps: initial_steps(),
        remediations: Vec::new(),
        started_at_ms: 0,
        finished_at_ms: None,
    }
}

fn is_process_elevated() -> bool {
    #[cfg(windows)]
    {
        return crate::mxc::is_process_elevated();
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub(super) fn state_slot() -> &'static Mutex<SandboxPreflightReport> {
    PREFLIGHT_STATE.get_or_init(|| Mutex::new(new_idle_report()))
}

/// 最近一次**本进程内**进入终态的 preflight 运行是否实测到写隔离。
///
/// `None` 表示本进程尚未完成任何一次预检（`Idle` / `Running`）。该布尔缓存只用于
/// 能力报告的 fail-closed 呈现，**不是**隔离证明：证明只能通过
/// [`enforcement_proof`] 取得，不能由本函数的返回值构造。
pub fn cached_write_isolation_verified() -> Option<bool> {
    match CACHED_WRITE_ISOLATION.load(Ordering::Acquire) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// 当前进程内有效的写隔离证明。
///
/// 只有本进程内一次真实 preflight 运行以 `Completed` 结束、报告
/// `filesystem_write_enforced == true`，且生效后端确实执行过写隔离探针时才会签发；
/// 其余时刻（未预检、`Running`、`Failed`、仅能力缓存为真）一律返回 `None`。
pub fn enforcement_proof() -> Option<crate::EnforcementProof> {
    crate::enforcement::current()
}

/// 取消旧证明并把能力缓存清回“未验证”，随后执行一轮新预检。
///
/// 预检运行期间、失败后、工作线程启动失败后，能力查询都必须保持 fail-closed。
fn begin_run() {
    CACHED_WRITE_ISOLATION.store(0, Ordering::Release);
    crate::enforcement::begin_run();
}

fn spawn_worker(run_id: &str) -> std::io::Result<()> {
    let owned = run_id.to_owned();
    std::thread::Builder::new()
        .name(format!("sbx-preflight-{run_id}"))
        .spawn(move || execute_guarded(&owned))
        .map(|_handle| ())
}

/// 在预检工作线程/阻塞执行中运行探针，并把 panic 也收敛为 `Failed`，
/// 不让状态永久停在 `Running`。
fn execute_guarded(run_id: &str) {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::execute_preflight_run(run_id);
    }));
    if outcome.is_err() {
        fail_run(
            run_id,
            "preflight worker panicked before reaching a terminal state",
            "预检内部异常；写隔离保持未验证。请重试 preflight。",
        );
    }
}

/// 把当前这一轮运行收敛为 `Failed`（fail-closed），并撤销任何证明。
fn fail_run(run_id: &str, detail: &str, remediation: &str) {
    {
        let mut guard = state_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.run_id != run_id {
            return;
        }
        for step in &mut guard.steps {
            if step.status == SandboxPreflightStepStatus::Running {
                step.status = SandboxPreflightStepStatus::Failed;
                step.detail = detail.to_owned();
            }
        }
        if !guard.remediations.iter().any(|existing| existing == remediation) {
            guard.remediations.push(remediation.to_owned());
        }
    }
    finish_run(
        run_id,
        SandboxPreflightState::Failed,
        SandboxBackend::None,
        false,
        false,
    );
}

/// 当前进程是否处于交互式用户会话（Windows 下非 Session 0；其他平台默认 `true`）。
pub fn is_interactive_session() -> bool {
    #[cfg(windows)]
    {
        return crate::mxc::is_interactive_session();
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// daemon 冷启动自动预检入口（ADR-0090 M1-1）：仅在交互会话内以非强制、幂等方式
/// 异步触发首轮行为探针，不阻塞主链路；若处于 Session 0 则直接跳过返回 `None`。
pub fn start_auto_if_interactive() -> Option<SandboxPreflightReport> {
    start_auto_if_interactive_with(is_interactive_session(), spawn_worker)
}

pub(super) fn start_auto_if_interactive_with(
    interactive: bool,
    spawn: impl FnOnce(&str) -> std::io::Result<()>,
) -> Option<SandboxPreflightReport> {
    if !interactive {
        return None;
    }
    Some(start_with(false, spawn))
}

pub fn start(force: bool) -> SandboxPreflightReport {
    start_with(force, spawn_worker)
}

/// 与 [`start`] 相同，但允许注入工作线程启动器（测试用它复现 spawn 失败）。
pub(super) fn start_with(
    force: bool,
    spawn: impl FnOnce(&str) -> std::io::Result<()>,
) -> SandboxPreflightReport {
    let caps = SandboxCapabilities::detect();
    let run_id = {
        let mut guard = state_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.state == SandboxPreflightState::Running {
            return guard.clone();
        }
        if !force
            && matches!(
                guard.state,
                SandboxPreflightState::Completed | SandboxPreflightState::Failed
            )
        {
            return guard.clone();
        }
        let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        let run_id = format!("preflight_{}_{seq}", std::process::id());
        let steps = initial_steps();
        let first_step = steps.first().map(|s| s.id.clone());
        *guard = SandboxPreflightReport {
            run_id: run_id.clone(),
            state: SandboxPreflightState::Running,
            platform: caps.platform_str().to_string(),
            effective_backend: caps.backend,
            filesystem_write_enforced: caps.filesystem_write_isolation,
            network_isolation_enforced: caps.network_isolation,
            pty_supported: false,
            elevated: is_process_elevated(),
            progress_percent: 0,
            current_step_id: first_step,
            steps,
            remediations: Vec::new(),
            started_at_ms: now_ms(),
            finished_at_ms: None,
        };
        begin_run();
        run_id
    };

    if let Err(error) = spawn(&run_id) {
        fail_run(
            &run_id,
            &format!("spawn preflight worker thread failed: {error}"),
            "预检工作线程未能启动；写隔离保持未验证，可稍后重试 preflight。",
        );
    }

    status()
}

pub fn status() -> SandboxPreflightReport {
    // B10: querying status must never secretly start a preflight run. An
    // `Idle` snapshot truthfully reports "not yet verified" and exposes no
    // proof; callers must invoke `start` / `run_blocking` explicitly.
    state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub fn run_blocking() -> SandboxPreflightReport {
    let caps = SandboxCapabilities::detect();
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let run_id = format!("preflight_sync_{}_{seq}", std::process::id());
    {
        let mut guard = state_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let steps = initial_steps();
        let first_step = steps.first().map(|s| s.id.clone());
        *guard = SandboxPreflightReport {
            run_id: run_id.clone(),
            state: SandboxPreflightState::Running,
            platform: caps.platform_str().to_string(),
            effective_backend: caps.backend,
            filesystem_write_enforced: caps.filesystem_write_isolation,
            network_isolation_enforced: caps.network_isolation,
            pty_supported: false,
            elevated: is_process_elevated(),
            progress_percent: 0,
            current_step_id: first_step,
            steps,
            remediations: Vec::new(),
            started_at_ms: now_ms(),
            finished_at_ms: None,
        };
        begin_run();
    }
    execute_guarded(&run_id);
    state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub(crate) fn finish_run(
    run_id: &str,
    state: SandboxPreflightState,
    effective_backend: SandboxBackend,
    filesystem_write_enforced: bool,
    network_isolation_enforced: bool,
) {
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    guard.state = state;
    guard.effective_backend = effective_backend;
    guard.filesystem_write_enforced = filesystem_write_enforced;
    guard.network_isolation_enforced = network_isolation_enforced;
    guard.pty_supported = false;
    guard.progress_percent = 100;
    guard.current_step_id = None;
    guard.finished_at_ms = Some(now_ms());
    if matches!(
        state,
        SandboxPreflightState::Completed | SandboxPreflightState::Failed
    ) {
        CACHED_WRITE_ISOLATION.store(
            if filesystem_write_enforced { 2 } else { 1 },
            Ordering::Release,
        );
        crate::enforcement::settle_run(run_id, state, effective_backend, filesystem_write_enforced);
    }
}

/// Windows MXC 行为探针结束后的唯一收口：更新报告/缓存并按真实维度签发证明。
#[cfg(windows)]
pub(crate) fn finish_mxc_run(
    run_id: &str,
    backend: SandboxBackend,
    verdict: crate::enforcement::ProbeVerdict,
) {
    let valid_backend = matches!(
        backend,
        SandboxBackend::WindowsProcessContainer | SandboxBackend::WindowsLayeredIsolationPsec
    );
    let verified = verdict.write_verified && verdict.read_verified && valid_backend;
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    guard.state = if verified {
        SandboxPreflightState::Completed
    } else {
        SandboxPreflightState::Failed
    };
    guard.effective_backend = if verified {
        backend
    } else {
        SandboxBackend::None
    };
    guard.filesystem_write_enforced = verified;
    guard.network_isolation_enforced = verified && verdict.network_verified;
    guard.pty_supported = verified
        && backend == SandboxBackend::WindowsLayeredIsolationPsec
        && verdict.pty_verified;
    guard.progress_percent = 100;
    guard.current_step_id = None;
    guard.finished_at_ms = Some(now_ms());
    CACHED_WRITE_ISOLATION.store(if verified { 2 } else { 1 }, Ordering::Release);
    crate::enforcement::settle_mxc_run(run_id, guard.state, guard.effective_backend, verdict);
}

/// Linux 行为探针结束后的唯一收口：更新报告/缓存并按真实维度签发证明。
#[cfg(target_os = "linux")]
pub(crate) fn finish_linux_run(
    run_id: &str,
    backend: SandboxBackend,
    verdict: crate::enforcement::ProbeVerdict,
) {
    let verified = verdict.write_verified
        && verdict.read_verified
        && matches!(
            backend,
            SandboxBackend::LinuxBubblewrap | SandboxBackend::LinuxLandlockSeccomp
        );
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    guard.state = if verified {
        SandboxPreflightState::Completed
    } else {
        SandboxPreflightState::Failed
    };
    guard.effective_backend = if verified {
        backend
    } else {
        SandboxBackend::None
    };
    guard.filesystem_write_enforced = verified;
    guard.network_isolation_enforced = verified && verdict.network_verified;
    guard.pty_supported = verified;
    guard.progress_percent = 100;
    guard.current_step_id = None;
    guard.finished_at_ms = Some(now_ms());
    CACHED_WRITE_ISOLATION.store(if verified { 2 } else { 1 }, Ordering::Release);
    crate::enforcement::settle_linux_run(run_id, guard.state, guard.effective_backend, verdict);
}

/// macOS Seatbelt 行为探针结束后的唯一收口：更新报告/缓存并按真实维度签发证明。
#[cfg(target_os = "macos")]
pub(crate) fn finish_macos_run(
    run_id: &str,
    backend: SandboxBackend,
    verdict: crate::enforcement::ProbeVerdict,
) {
    let verified = verdict.write_verified
        && verdict.read_verified
        && backend == SandboxBackend::MacosSeatbelt;
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.run_id != run_id {
        return;
    }
    guard.state = if verified {
        SandboxPreflightState::Completed
    } else {
        SandboxPreflightState::Failed
    };
    guard.effective_backend = if verified {
        backend
    } else {
        SandboxBackend::None
    };
    guard.filesystem_write_enforced = verified;
    guard.network_isolation_enforced = verified && verdict.network_verified;
    guard.pty_supported = verified;
    guard.progress_percent = 100;
    guard.current_step_id = None;
    guard.finished_at_ms = Some(now_ms());
    CACHED_WRITE_ISOLATION.store(if verified { 2 } else { 1 }, Ordering::Release);
    crate::enforcement::settle_macos_run(run_id, guard.state, guard.effective_backend, verdict);
}

/// 运行期真实后端错误 / 安全类 warning 后撤销证明，并把报告降级为 Failed。
#[cfg(windows)]
pub(crate) fn note_runtime_failure() {
    CACHED_WRITE_ISOLATION.store(1, Ordering::Release);
    let mut guard = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.state == SandboxPreflightState::Completed {
        guard.state = SandboxPreflightState::Failed;
        guard.filesystem_write_enforced = false;
        guard.network_isolation_enforced = false;
        guard.progress_percent = 100;
        guard.finished_at_ms = Some(now_ms());
        let message =
            "沙箱运行期返回真实后端错误或安全类告警，隔离证明已撤销；请重新运行 preflight。"
                .to_owned();
        if !guard.remediations.contains(&message) {
            guard.remediations.push(message);
        }
    }
}
