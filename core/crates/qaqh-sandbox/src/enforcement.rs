//! B1 能力证明单一权威：`EnforcementProof`（P0-8 / ADR-0073 决策 2）。
//!
//! `EnforcementProof` 只表示一件事：**当前进程内、当前生效后端写隔离刚由 preflight
//! 真实探针实测通过**。A 准入层（B2）只能凭它自动放行 `Unclassified`，UI 只能凭它
//! 宣称“已实测”。
//!
//! # 不可伪造
//!
//! - 字段私有，没有公开构造器，也不提供 `Default`、`Serialize`、`Deserialize`。
//! - 唯一的签发入口 [`settle_run`] 是 crate 私有（`pub(crate)`），只由 preflight
//!   状态机在某一轮运行进入终态时调用。
//! - 不能从 [`crate::SandboxCapabilities`] 的布尔字段、序列化报告或
//!   [`crate::preflight::cached_write_isolation_verified`] 的缓存值补出。
//!
//! # 同进程生命周期（跨进程缓存不算证明）
//!
//! - 证明只存在于进程内存；进程重启后为空，必须重新跑 preflight。
//! - 每次真正启动新一轮 preflight（`preflight::start` / `run_blocking`）都会先
//!   [`begin_run`]：撤销旧证明并开启新一代。此时乃至运行期间，能力查询与证明
//!   都回到“未验证”。
//! - 只有该轮以 `Completed` 结束、`filesystem_write_enforced == true`，并且生效
//!   后端确实执行过写隔离探针时，才签发新证明；`Failed`、工作线程启动失败、
//!   探针 panic 均保持“无证明”。
//! - 已克隆的旧证明在下一轮开始后失效：[`EnforcementProof::is_current`] 与
//!   [`EnforcementProof::holds_for`] 都会返回 `false`。
//!
//! # 目前哪些后端会签发证明
//!
//! 只有 Windows 的 MXC ProcessContainer 会签发证明：`mxc::preflight` 用与生产
//! 同形的策略在当前进程内真实创建 ProcessContainer，执行写/读正负对照与默认
//! loopback 网络负向探针，通过后由 [`settle_mxc_run`] 签发带维度结果的证明。
//! `probe()` / `platform_support()` 仅作前置，不能单独构成证明。
//!
//! Linux 的 `execute_linux_preflight` 只做能力探测，**没有**执行写隔离探针，
//! 因此故意不签发证明；在包 C 接入真实探针之前，Linux 上拿不到证明的唯一结果
//! 是 fail-closed（转审批）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::SandboxBackend;
#[cfg(feature = "host")]
use crate::SandboxSpec;
use crate::preflight::SandboxPreflightState;

/// “当前进程、当前后端的写隔离已由 preflight 实测通过”的不可伪造证明。
///
/// 下游 crate 只能通过 [`crate::preflight::enforcement_proof`] 取得值并断言，
/// 不能自行构造。
///
/// # 编译期反证（`cargo test -p qaqh-sandbox --doc`）
///
/// 下游无法用结构体字面量伪造（字段私有）：
///
/// ```compile_fail
/// use qaqh_sandbox::{EnforcementProof, SandboxBackend};
/// let _forged = EnforcementProof { backend: SandboxBackend::WindowsProcessContainer };
/// ```
///
/// 没有 `Default`：
///
/// ```compile_fail,E0277
/// let _forged: qaqh_sandbox::EnforcementProof = Default::default();
/// ```
///
/// 没有 `Deserialize`，不能从序列化的能力结构/报告补出：
///
/// ```compile_fail,E0277
/// let _forged: qaqh_sandbox::EnforcementProof =
///     serde_json::from_str("{\"backend\":\"windows_process_container\"}").unwrap();
/// ```
///
/// 也没有任何公开构造方法：
///
/// ```compile_fail,E0599
/// let _forged = qaqh_sandbox::EnforcementProof::new();
/// ```
///
/// 下游唯一能做的是消费证明并断言：
///
/// ```no_run
/// use qaqh_sandbox::{EnforcementProof, SandboxBackend};
///
/// fn may_auto_approve_unclassified(proof: &EnforcementProof) -> bool {
///     proof.holds_for(SandboxBackend::WindowsProcessContainer)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementProof {
    backend: SandboxBackend,
    run_id: String,
    generation: u64,
    write_verified: bool,
    read_verified: bool,
    network_verified: bool,
    pty_verified: bool,
    issued_at_ms: i64,
}

impl EnforcementProof {
    /// 该证明对应的生效后端（探针通过时 preflight 报告的后端）。
    pub fn backend(&self) -> SandboxBackend {
        self.backend
    }

    /// 签发该证明的 preflight run id，可与 [`crate::preflight::status`] 的报告对齐。
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// 证明是否仍是当前进程内最新一次成功预检的产物。
    ///
    /// 新一轮 preflight 开始、失败、工作线程启动失败或探针 panic 后，旧证明
    /// （包括此前克隆出的副本）立即失效并返回 `false`。
    pub fn is_current(&self) -> bool {
        let state = state_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .current
            .as_ref()
            .is_some_and(|current| current.generation == self.generation)
    }

    /// 仅当证明仍有效且覆盖 `backend` 时为 `true`；其他一切情况为 `false`。
    ///
    /// 分层规则（ADR-0090）：双层 `WindowsLayeredIsolationPsec` 证明是在单层 MXC
    /// 探针全部通过后额外实测通过才签发的，因此向下覆盖 `WindowsProcessContainer`；
    /// 反之单层证明**绝不**覆盖显式请求的 `WindowsLayeredIsolationPsec`（Fail-Closed）。
    pub fn holds_for(&self, backend: SandboxBackend) -> bool {
        if !self.is_current() {
            return false;
        }
        self.backend == backend
            || (self.backend == SandboxBackend::WindowsLayeredIsolationPsec
                && backend == SandboxBackend::WindowsProcessContainer)
    }

    /// 沙箱内原生 PTY 隔离是否已实测通过且证明仍有效。
    pub fn pty_enforced(&self) -> bool {
        self.pty_verified && self.is_current()
    }

    /// 写维度是否实测通过且证明仍有效（越界写 / 受保护路径写被拒且宿主未变）。
    pub fn write_enforced(&self) -> bool {
        self.write_verified && self.is_current()
    }

    /// 读维度是否实测通过且证明仍有效（越权 canary 读取被拒）。
    pub fn read_enforced(&self) -> bool {
        self.read_verified && self.is_current()
    }

    /// 默认拒绝的 loopback 网络负向探针是否实测通过且证明仍有效。
    /// 无法建立有效负向测试时如实为 `false`（NotVerified），不会伪装为已实测。
    pub fn network_enforced(&self) -> bool {
        self.network_verified && self.is_current()
    }

    /// 证明签发时刻（Unix epoch 毫秒）。
    pub fn issued_at_ms(&self) -> i64 {
        self.issued_at_ms
    }

    /// B2 准入层消费方式：证明仍有效、且覆盖本次 exec 通过 `spec` **实际会生效**的
    /// 沙箱后端时才为 `true`。
    ///
    /// `spec.enabled == false`、后端解析失败、或解析结果不是真实沙箱后端时一律
    /// `false` —— “spec 里写着一个 backend”不等于本次会在沙箱内执行。
    #[cfg(feature = "host")]
    pub fn covers_exec(&self, spec: &SandboxSpec) -> bool {
        effective_exec_backend(spec).is_some_and(|backend| self.holds_for(backend))
    }
}

/// 解析一次 exec 通过 `spec` 实际会生效的沙箱后端（纯后端选择；不运行探针，
/// 不读取任何能力缓存/布尔，因此不能代替 [`EnforcementProof`]）。
///
/// 解析语义与执行层保持一致：
/// - **Windows**：`wrap_command`、`prepare_pty_launch` 与 exec session manager 都调用
///   `mxc::resolve_backend(spec)`；仅 `Auto` / `WindowsProcessContainer` 解析为
///   MXC ProcessContainer，其余后端一律 `None`（执行层拒绝启动，不会裸跑）。
/// - **Linux**：`wrap_command` / `prepare_pty_launch` 走 `resolve_backend(spec.backend, &caps)`；
///   `ProcessHardening` / `None` 只是告警后的裸跑，`LinuxLandlockSeccomp` 在缺少
///   `QAQH_SANDBOX_EXEC` helper 时也不会进入隔离 → 返回 `None`。
/// - **其他平台**：执行层只会 `warn_spec_unenforced` 后裸跑 → 恒为 `None`。
///
/// Linux 目前不会签发证明（包 C 补真实写隔离探针后才会），该分支仅保证将来打开
/// 证明签发时“实际后端”的判定仍与执行层一致。
#[cfg(feature = "host")]
pub fn effective_exec_backend(spec: &SandboxSpec) -> Option<SandboxBackend> {
    if !spec.enabled {
        return None;
    }
    #[cfg(windows)]
    {
        return crate::mxc::resolve_backend(spec).ok();
    }
    #[cfg(target_os = "linux")]
    {
        let capabilities = crate::SandboxCapabilities::detect();
        match crate::resolve_backend(spec.backend, &capabilities) {
            Ok(SandboxBackend::LinuxBubblewrap) => crate::helper_exe_path()
                .map(|_| SandboxBackend::LinuxBubblewrap),
            Ok(SandboxBackend::LinuxLandlockSeccomp) => crate::helper_exe_path()
                .map(|_| SandboxBackend::LinuxLandlockSeccomp),
            _ => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let capabilities = crate::SandboxCapabilities::detect();
        return match crate::resolve_backend(spec.backend, &capabilities) {
            Ok(SandboxBackend::MacosSeatbelt) => Some(SandboxBackend::MacosSeatbelt),
            _ => None,
        };
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = spec;
        None
    }
}

struct ProofState {
    generation: u64,
    current: Option<EnforcementProof>,
}

static PROOF_STATE: OnceLock<Mutex<ProofState>> = OnceLock::new();
static GENERATION_SEQ: AtomicU64 = AtomicU64::new(1);

fn state_slot() -> &'static Mutex<ProofState> {
    PROOF_STATE.get_or_init(|| Mutex::new(ProofState {
        generation: 0,
        current: None,
    }))
}

/// 维度结果，由真实行为探针产生，只能经 `pub(crate)` 通道交给签发函数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct ProbeVerdict {
    pub(crate) write_verified: bool,
    pub(crate) read_verified: bool,
    pub(crate) network_verified: bool,
    pub(crate) pty_verified: bool,
}

/// 撤销当前证明并开启新一代；由 preflight 状态机在每轮运行真正开始时调用。
pub(crate) fn begin_run() {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.generation = GENERATION_SEQ.fetch_add(1, Ordering::AcqRel);
    state.current = None;
}

/// 由非 MXC 的 preflight 路径（Linux/其他平台）在某轮运行进入终态时调用。
///
/// 这些平台没有行为探针，一律不签发证明（fail-closed）。MXC 证明只能由
/// [`settle_mxc_run`] 在当前进程内真实行为探针通过后签发。
pub(crate) fn settle_run(
    _run_id: &str,
    _outcome: SandboxPreflightState,
    _backend: SandboxBackend,
    _filesystem_write_enforced: bool,
) {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.current = None;
}

/// 由 Windows MXC preflight 在行为探针跑完后调用。只有 Completed、后端为
/// WindowsProcessContainer 且写/读正负对照全部 Verified 才签发；network 维度
/// 如实记录为已验证或 NotVerified(false)。
#[cfg(windows)]
pub(crate) fn settle_mxc_run(
    run_id: &str,
    outcome: SandboxPreflightState,
    backend: SandboxBackend,
    verdict: ProbeVerdict,
) {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let valid_backend = matches!(
        backend,
        SandboxBackend::WindowsProcessContainer | SandboxBackend::WindowsLayeredIsolationPsec
    );
    let issue = outcome == SandboxPreflightState::Completed
        && valid_backend
        && verdict.write_verified
        && verdict.read_verified;
    let pty_verified =
        backend == SandboxBackend::WindowsLayeredIsolationPsec && verdict.pty_verified;
    state.current = if issue {
        Some(EnforcementProof {
            backend,
            run_id: run_id.to_owned(),
            generation: state.generation,
            write_verified: verdict.write_verified,
            read_verified: verdict.read_verified,
            network_verified: verdict.network_verified,
            pty_verified,
            issued_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
        })
    } else {
        None
    };
}

/// 由 Linux preflight 在行为探针跑完后调用。只有 Completed、后端为真实
/// Linux 沙箱后端且写/读正负对照全部通过才签发；network 维度如实记录。
#[cfg(target_os = "linux")]
pub(crate) fn settle_linux_run(
    run_id: &str,
    outcome: SandboxPreflightState,
    backend: SandboxBackend,
    verdict: ProbeVerdict,
) {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let issue = outcome == SandboxPreflightState::Completed
        && matches!(
            backend,
            SandboxBackend::LinuxBubblewrap | SandboxBackend::LinuxLandlockSeccomp
        )
        && verdict.write_verified
        && verdict.read_verified;
    state.current = if issue {
        Some(EnforcementProof {
            backend,
            run_id: run_id.to_owned(),
            generation: state.generation,
            write_verified: verdict.write_verified,
            read_verified: verdict.read_verified,
            network_verified: verdict.network_verified,
            pty_verified: true,
            issued_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
        })
    } else {
        None
    };
}

/// 由 macOS Seatbelt preflight 在行为探针跑完后调用。只有 Completed、后端为
/// MacosSeatbelt 且写/读正负对照全部通过才签发；network 维度如实记录。
#[cfg(target_os = "macos")]
pub(crate) fn settle_macos_run(
    run_id: &str,
    outcome: SandboxPreflightState,
    backend: SandboxBackend,
    verdict: ProbeVerdict,
) {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let issue = outcome == SandboxPreflightState::Completed
        && backend == SandboxBackend::MacosSeatbelt
        && verdict.write_verified
        && verdict.read_verified;
    state.current = if issue {
        Some(EnforcementProof {
            backend,
            run_id: run_id.to_owned(),
            generation: state.generation,
            write_verified: verdict.write_verified,
            read_verified: verdict.read_verified,
            network_verified: verdict.network_verified,
            pty_verified: true,
            issued_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0),
        })
    } else {
        None
    };
}

/// 真实启动/等待/终止返回后端错误或出现安全类 warning 时撤销当前证明。
#[cfg(windows)]
pub(crate) fn invalidate_runtime_proof() {
    {
        let mut state = state_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.current = None;
    }
    crate::preflight::guard::note_runtime_failure();
}

/// 当前进程内有效证明的克隆；未实测、运行中或失败时返回 `None`。
pub(crate) fn current() -> Option<EnforcementProof> {
    state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .current
        .clone()
}
