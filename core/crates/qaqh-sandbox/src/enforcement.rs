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
//! Windows 的 `execute_windows_preflight` 会真实创建受限令牌 + DACL，写入授权
//! 目录并验证越权写入被内核拒绝，因此 `WindowsToken` / `WindowsRedirect` 在
//! 探针全部通过后签发证明。Linux 的 `execute_linux_preflight` 目前只做能力探测
//! （bwrap 版本/命名空间探针、Landlock 与 seccomp 字段读取），**没有**执行写隔离
//! 探针，因此故意不签发证明；在包 C 接入真实探针之前，Linux 上拿不到证明的
//! 唯一结果是 fail-closed（转审批）。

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
/// let _forged = EnforcementProof { backend: SandboxBackend::WindowsToken };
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
///     serde_json::from_str("{\"backend\":\"windows_token\"}").unwrap();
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
///     proof.holds_for(SandboxBackend::WindowsToken)
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementProof {
    backend: SandboxBackend,
    run_id: String,
    generation: u64,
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

    /// 仅当证明仍有效且针对 `backend` 签发时为 `true`；其他一切情况为 `false`。
    pub fn holds_for(&self, backend: SandboxBackend) -> bool {
        self.backend == backend && self.is_current()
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
///   `sbx_map::resolve_windows_backend(spec)`；`Err` 表示执行层会直接拒绝启动，
///   `Ok(None)` 表示裸跑 → 两者都返回 `None`。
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
        return crate::sbx_map::resolve_windows_backend(spec).ok().flatten();
    }
    #[cfg(target_os = "linux")]
    {
        let capabilities = crate::SandboxCapabilities::detect();
        match crate::resolve_backend(spec.backend, &capabilities) {
            Ok(SandboxBackend::LinuxBubblewrap) => Some(SandboxBackend::LinuxBubblewrap),
            Ok(SandboxBackend::LinuxLandlockSeccomp) => {
                match std::env::var_os(crate::HELPER_ENV) {
                    Some(helper) if !helper.is_empty() => Some(SandboxBackend::LinuxLandlockSeccomp),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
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

/// 只有真正执行了写隔离探针的后端才有资格签发证明。
///
/// Windows preflight 实测“授权目录可写 + 越权路径被内核拒绝”；Linux preflight
/// 目前只做能力探测（见模块文档），因此故意返回 `false`。
fn backend_has_live_write_probe(backend: SandboxBackend) -> bool {
    matches!(
        backend,
        SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect
    )
}

/// 撤销当前证明并开启新一代；由 preflight 状态机在每轮运行真正开始时调用。
pub(crate) fn begin_run() {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.generation = GENERATION_SEQ.fetch_add(1, Ordering::AcqRel);
    state.current = None;
}

/// 由 preflight 状态机在某轮运行进入终态时调用。
///
/// 只有 `Completed` + `filesystem_write_enforced` + 真实探针后端同时成立才签发
/// 新证明；其余终态一律撤销证明。
pub(crate) fn settle_run(
    run_id: &str,
    outcome: SandboxPreflightState,
    backend: SandboxBackend,
    filesystem_write_enforced: bool,
) {
    let mut state = state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.current = if outcome == SandboxPreflightState::Completed
        && filesystem_write_enforced
        && backend_has_live_write_probe(backend)
    {
        Some(EnforcementProof {
            backend,
            run_id: run_id.to_owned(),
            generation: state.generation,
        })
    } else {
        None
    };
}

/// 当前进程内有效证明的克隆；未实测、运行中或失败时返回 `None`。
pub(crate) fn current() -> Option<EnforcementProof> {
    state_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .current
        .clone()
}
