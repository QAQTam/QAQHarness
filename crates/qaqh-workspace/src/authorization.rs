//! Permission admission and single-use authorization proofs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::tool_api::{
    CancellationToken, SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource,
};

// P0-2：`SUBAGENT_SANDBOX` 线程态（`set_subagent_sandbox` / `is_subagent_sandbox`）
// 已退役——沙箱模式由调用方通过 `ToolCallContext::sandbox` 显式携带。

/// 沙箱内的「跨区」判定。
///
/// 参数路径在 `extract_target_paths` 里已经解析成绝对路径
/// （`permission.rs` 末尾的 `map(resolve_target_path)`，基准是当前会话工作区），
/// 所以这里只剩一件事要处理：**会话没有绑定工作区**（`""` / `"."`）时不做跨区
/// 判定——没有工作区就没有「区外」。否则子代理连自己会话里的普通文件都读不了，
/// 实测报错正是 `reads outside the workspace are host-only`（该守卫已于
/// 2026-10-15 随「读自由对齐」撤销，但 workspace_unset 不做跨区判定的理由不变）。
///
/// 放宽只覆盖文件读写：调用方仅在文件操作分支使用本函数；exec / 网络 / MCP 的
/// 拒绝不依赖工作区，不受影响。
fn sandbox_within_workspace(
    resources: &[PathBuf],
    workspace_root: &Path,
    workspace_unset: bool,
) -> bool {
    workspace_unset || crate::permission::all_within_workspace(resources, workspace_root)
}

/// Identity of a single tool invocation destined for a handler.
#[derive(Debug, Clone)]
pub struct ToolInvocation {
    pub session_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    /// 能力类别（handler 声明）：权限决策的单一事实源，取代名字表。
    pub category: crate::permission::ToolCategory,
}

/// 授权凭证的签发路径（审计用）：这次调用**为什么被放行**。
///
/// 凭证本身不区分签发路径（单次性由类型保证），但审计账本必须能回答
/// 「自动放行还是用户批准」——决策链因此显式随凭证传递。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    /// 策略自动放行（含 MCP D5 快路径与 skip-permissions bypass）。
    Auto,
    /// 用户在审批通道显式批准（一次性凭证）。
    UserApproved,
    /// 子代理沙箱内自动批准（工作区内文件操作）。
    SandboxAuto,
    /// 沙箱文件写强制成立时，只读分类器批准的 exec（ADR 2026-10-09 决策 1/2）。
    SandboxClassified,
}

impl GrantKind {
    /// 审计词汇表（v2 `decision.outcome`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::UserApproved => "user_approved",
            Self::SandboxAuto => "sandbox_auto",
            Self::SandboxClassified => "sandbox_classified",
        }
    }
}

/// Authorization proof required to dispatch a handler.
///
/// Fields and construction stay private to this crate. External callers can
/// only obtain a proof through [`admit`] or [`PermissionChallenge::approve`].
#[derive(Clone)]
pub struct AuthorizedToolCall {
    invocation: ToolInvocation,
    resources: Vec<PathBuf>,
    workspace_root: PathBuf,
    grant: GrantKind,
    _sealed: (),
}

impl AuthorizedToolCall {
    pub(crate) fn new(
        invocation: ToolInvocation,
        resources: Vec<PathBuf>,
        workspace_root: PathBuf,
        grant: GrantKind,
    ) -> Self {
        Self {
            invocation,
            resources,
            workspace_root,
            grant,
            _sealed: (),
        }
    }

    /// 凭证签发路径（审计用）。
    pub fn grant(&self) -> GrantKind {
        self.grant
    }

    pub fn session_id(&self) -> &str {
        &self.invocation.session_id
    }

    pub fn call_id(&self) -> &str {
        &self.invocation.call_id
    }

    pub fn tool_name(&self) -> &str {
        &self.invocation.tool_name
    }

    pub fn args(&self) -> &serde_json::Value {
        &self.invocation.args
    }

    pub fn resources(&self) -> &[PathBuf] {
        &self.resources
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub(crate) fn into_parts(self) -> (ToolInvocation, Vec<PathBuf>, PathBuf, GrantKind) {
        (
            self.invocation,
            self.resources,
            self.workspace_root,
            self.grant,
        )
    }
}

/// Result of the admission gate.
pub enum Admission {
    Authorized(AuthorizedToolCall),
    ApprovalRequired(PermissionChallenge),
    Denied(String),
}

/// Immutable snapshot of a call that requires user approval.
///
/// Approval consumes the challenge, making the grant single-use by type.
pub struct PermissionChallenge {
    context: Box<ToolCallContext>,
    tool_name: String,
    normalized_args: serde_json::Value,
    resources: Vec<PathBuf>,
    reason: String,
    category: crate::permission::ToolCategory,
    risk: crate::permission::PermissionRisk,
    consequence: String,
    created_at: Instant,
    _sealed: (),
}

impl PermissionChallenge {
    fn new(
        invocation: ToolInvocation,
        context: ToolCallContext,
        reason: String,
        resources: Vec<PathBuf>,
        category: crate::permission::ToolCategory,
        risk: crate::permission::PermissionRisk,
        consequence: String,
    ) -> Self {
        Self {
            context: Box::new(context),
            tool_name: invocation.tool_name,
            normalized_args: invocation.args,
            resources,
            reason,
            category,
            risk,
            consequence,
            created_at: Instant::now(),
            _sealed: (),
        }
    }

    pub fn session_id(&self) -> &str {
        &self.context.session_id
    }

    pub fn call_id(&self) -> &str {
        &self.context.call_id
    }

    pub fn tool_name(&self) -> &str {
        &self.tool_name
    }

    pub fn normalized_args(&self) -> &serde_json::Value {
        &self.normalized_args
    }

    /// Minimal action description that remote approval UIs can render without
    /// receiving full normalized args (which may contain secrets in `env`).
    pub fn action_summary(&self) -> Option<String> {
        crate::permission::summarize_permission_action(&self.tool_name, &self.normalized_args)
    }

    pub fn resources(&self) -> &[PathBuf] {
        &self.resources
    }

    pub fn workspace_root(&self) -> &Path {
        &self.context.workspace_root
    }

    /// Explicit runtime context captured when the challenge was created.
    pub fn context(&self) -> &ToolCallContext {
        &self.context
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn category(&self) -> &crate::permission::ToolCategory {
        &self.category
    }

    pub fn risk(&self) -> crate::permission::PermissionRisk {
        self.risk
    }

    pub fn consequence(&self) -> &str {
        &self.consequence
    }

    /// Model-authored escalation justification (`exec_command.justification`)
    /// surfaced on the frontend approval card (ADR-0040).
    pub fn justification(&self) -> Option<String> {
        self.normalized_args
            .get("justification")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    pub fn is_expired(&self, ttl: Duration) -> bool {
        self.created_at.elapsed() > ttl
    }

    pub fn approve(self, approved: bool) -> Result<AuthorizedToolCall, ApprovalError> {
        self.approve_with_ttl(approved, Duration::from_secs(120))
    }

    pub(crate) fn approve_with_ttl(
        self,
        approved: bool,
        ttl: Duration,
    ) -> Result<AuthorizedToolCall, ApprovalError> {
        if !approved {
            return Err(ApprovalError::Rejected);
        }
        if self.is_expired(ttl) {
            return Err(ApprovalError::Expired);
        }
        let context = *self.context;
        let invocation = ToolInvocation {
            session_id: context.session_id.clone(),
            call_id: context.call_id.clone(),
            tool_name: self.tool_name,
            args: self.normalized_args,
            category: self.category,
        };
        Ok(AuthorizedToolCall::new(
            invocation,
            self.resources,
            context.workspace_root,
            GrantKind::UserApproved,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalError {
    Rejected,
    Expired,
    MissingOrReplayed,
}

fn legacy_tool_call_context(
    invocation: &ToolInvocation,
    permission_level: u8,
    workspace_root: &Path,
) -> ToolCallContext {
    ToolCallContext {
        call_id: invocation.call_id.clone(),
        session_id: invocation.session_id.clone(),
        workspace_root: workspace_root.to_path_buf(),
        permission_level: crate::permission::PermissionLevel::from_u8(permission_level),
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::for_permission(
            workspace_root.to_path_buf(),
            crate::permission::PermissionLevel::from_u8(permission_level),
            true,
        )
        .with_trusted_roots(load_persisted_trusted_folders()),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::ZERO,
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

/// Evaluate permission policy and bind the resulting proof to normalized resources.
pub fn admit(
    invocation: ToolInvocation,
    permission_level: u8,
    workspace_root: &Path,
    trusted_dirs: &HashSet<PathBuf>,
) -> Admission {
    let context = legacy_tool_call_context(&invocation, permission_level, workspace_root);
    admit_with_context(invocation, &context, trusted_dirs)
}

/// Evaluate permission policy using an explicit runtime context.
pub fn admit_with_context(
    invocation: ToolInvocation,
    context: &ToolCallContext,
    trusted_dirs: &HashSet<PathBuf>,
) -> Admission {
    // ── MCP 动态工具（D5 + S3，设计 §5.5）──
    //
    let level = context.permission_level;
    let sandboxed = matches!(context.sandbox, SandboxMode::Subagent);

    // 会话未绑定工作区（`""` / `"."` ⇒ 无边界）时，沙箱不做跨区判定——
    // 没有工作区就没有「区外」。见 `sandbox_within_workspace`。
    let workspace_unset = matches!(
        context
            .workspace_root
            .components()
            .collect::<Vec<_>>()
            .as_slice(),
        [] | [std::path::Component::CurDir]
    );
    let workspace_root = crate::permission::resolve_target_path(context.workspace_root.clone());
    // ADR 2026-10-09 决策 1/2/5：沙箱文件写强制成立时 exec 走分类器判据——
    // WorkspaceWrite 档仅只读分类自动放行；SandboxRun 档 exec 全部自动
    // （ReadOnly/Unclassified），Risky(deny 形态/网络) 落回常规审批。
    // 分类器只决定摩擦，不是安全边界——误判的兜底是 DACL 与 deny 模式。
    // 会话历史/凭据路径不可借 exec 自动放行外泄，命中即回退常规审批。
    // 审计 F1/P0（analysis-windows-appcontainer-projfs-2026-10-09）：自动放行
    // 不得信任平台级 detect——必须该次 launch 计划确实解析到 sbx 后端
    // （显式 Token/Redirect，或 Auto 已晋升 Redirect）；Auto 未晋升 = 不强制
    // = 不自动放行（fail-safe，与 direct.rs 的实际分派条件一致）。非 Windows
    // 平台没有已接线的写强制后端，该判定恒 false ⇒ exec 一律落回常规审批。
    let requests_escalation = invocation.tool_name == "exec_command"
        && invocation
            .args
            .get("with_escalated_permissions")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    let exec_backend_resolved =
        qaqh_sandbox::exec_backend_enforces_write_isolation(&context.sandbox_spec);
    let exec_class = if !sandboxed
        && invocation.tool_name == "exec_command"
        && !requests_escalation
        && context.sandbox_spec.enabled
        && exec_backend_resolved
        && qaqh_sandbox::SandboxCapabilities::detect().filesystem_write_isolation
    {
        Some(crate::permission::classify_exec_args(&invocation.args))
    } else {
        None
    };
    let exec_classified_auto = matches!(
        (&level, &exec_class),
        (
            crate::permission::PermissionLevel::WorkspaceWrite
                | crate::permission::PermissionLevel::SandboxRun,
            Some(
                crate::permission::ExecCommandClass::ReadOnly
                    | crate::permission::ExecCommandClass::Unclassified
            ),
        )
    );
    let exec_auto =
        exec_classified_auto && !exec_hits_self_administration_paths(&invocation, &workspace_root);
    let decision = if exec_auto {
        crate::permission::PermissionDecision::AutoApprove
    } else {
        crate::permission::needs_permission(
            level,
            &invocation.tool_name,
            &invocation.args,
            &workspace_root,
            trusted_dirs,
            invocation.category,
        )
    };
    match decision {
        crate::permission::PermissionDecision::AutoApprove => {
            let mut resources = crate::permission::extract_target_paths_in(
                &invocation.tool_name,
                &invocation.args,
                context.workspace_root.as_path(),
            );
            resources.sort();
            resources.dedup();
            // S3 改判（2026-10-15 用户拍板「读自由对齐」）：子代理与主代理
            // 共享读自由——跨 workspace 的 Read / exec 不再是沙箱边界（原先
            // 的「跨区拒读」守卫与 P1-④ exec 守卫一并撤销）。真正的线是
            // 敏感路径守卫（会话历史/凭据）：needs_permission 在 Read 规则
            // 前先行拦截，落到 AutoApprove 的沙箱 exec 在此补充强制——
            // skip-permissions bypass 不豁免会话文件外泄面。
            if sandboxed
                && invocation.tool_name == "exec_command"
                && exec_hits_self_administration_paths(&invocation, &workspace_root)
            {
                return Admission::Denied(format!(
                    "subagent sandbox denied 'exec': session files are host-only"
                ));
            }
            let grant = if exec_auto {
                GrantKind::SandboxClassified
            } else {
                GrantKind::Auto
            };
            Admission::Authorized(AuthorizedToolCall::new(
                invocation,
                resources,
                workspace_root,
                grant,
            ))
        }
        crate::permission::PermissionDecision::AskUser {
            reason,
            paths,
            category,
            risk,
            consequence,
        } => {
            if sandboxed {
                // 子代理沙箱：无审批通道，不产生弹窗事件。
                let file_ops = matches!(
                    category,
                    crate::permission::ToolCategory::Read | crate::permission::ToolCategory::Write
                );
                // daemon 自身管理面（config/profiles/secrets/daemon.json）必须保持
                // 拒绝：沙箱没有审批通道，被「未设置工作区」放宽顺带放行就等于
                // 让模型改自己的权限档位/出口。会话数据不在此列（2026-10 决定）。
                let sensitive = paths
                    .iter()
                    .any(|path| crate::permission::is_self_administration_path(path));
                if file_ops
                    && !sensitive
                    && sandbox_within_workspace(&paths, &workspace_root, workspace_unset)
                {
                    // workspace 内文件操作：自动批准（等价 Level 3 语义）。
                    let mut resources = crate::permission::extract_target_paths_in(
                        &invocation.tool_name,
                        &invocation.args,
                        context.workspace_root.as_path(),
                    );
                    resources.sort();
                    resources.dedup();
                    Admission::Authorized(AuthorizedToolCall::new(
                        invocation,
                        resources,
                        workspace_root,
                        GrantKind::SandboxAuto,
                    ))
                } else {
                    // Exec / Net / 跨 workspace：自动拒绝，防止越狱。
                    Admission::Denied(format!(
                        "subagent sandbox denied '{}': {reason}",
                        invocation.tool_name
                    ))
                }
            } else {
                // Carry the policy that will actually run, not a rebuilt
                // default: the challenge must describe the same sandbox the
                // dispatch will use (including an explicitly disabled one).
                let challenge_spec = context
                    .sandbox_spec
                    .clone()
                    .with_trusted_roots(trusted_dirs.iter().cloned());
                let challenge_context = ToolCallContext {
                    workspace_root: workspace_root.clone(),
                    sandbox_spec: challenge_spec,
                    ..context.clone()
                };
                Admission::ApprovalRequired(PermissionChallenge::new(
                    invocation,
                    challenge_context,
                    reason,
                    paths,
                    category,
                    risk,
                    consequence,
                ))
            }
        }
    }
}

// ── 显式 TrustedFolderStore + 单一 admit 门面（PR-1-1 / B1 · v4.10 P5-3）──
//
// 进程级全局信任槽（懒加载单例互斥槽）已物理删除：信任目录的唯一权威是
// `QaqhService` 持有的 `TrustedFolderStore` 实例（随 `ToolPolicySnapshot`
// 下传给会话工具面）。同一进程可并存多份 store（不同 service/测试实例），
// 互不串台——反证见本文件末尾 `trusted_folder_store_isolated_per_service_instance`。

/// 显式信任目录库（v4.10 P5-3 冻结签名）：包装 [`crate::permission::TrustedFolderSet`]，
/// `load_default()` 沿用旧进程级信任文件（`TrustedFolderSet::load("")`），
/// `trust()` 落盘后回读校验，`snapshot()` 供 `ToolPolicySnapshot.trusted_dirs`
/// 装配（与会话内存 trust 合并前的持久层）。
#[derive(Clone)]
pub struct TrustedFolderStore {
    inner: Arc<std::sync::RwLock<crate::permission::TrustedFolderSet>>,
}

impl Default for TrustedFolderStore {
    fn default() -> Self {
        Self::load_default()
    }
}

impl std::fmt::Debug for TrustedFolderStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TrustedFolderStore")
            .field("trusted_dirs", &self.snapshot())
            .finish()
    }
}

/// 纯无状态解析辅助：读旧进程级信任文件当前落盘内容。全局可变状态已删，
/// 本函数只读不写——供旧 admit 门面的沙箱可信根装配使用。
pub fn load_persisted_trusted_folders() -> HashSet<PathBuf> {
    crate::permission::TrustedFolderSet::load("").set().clone()
}

impl TrustedFolderStore {
    /// 语义与旧全局惰性初始化逐字一致：进程级共享信任文件（`load("")`）。
    pub fn load_default() -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(
                crate::permission::TrustedFolderSet::load(""),
            )),
        }
    }

    /// 当前信任目录快照（`ToolPolicySnapshot.trusted_dirs` 的持久层来源）。
    pub fn snapshot(&self) -> HashSet<PathBuf> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set()
            .clone()
    }

    /// 运行期信任写入（持久 scope 批准的 "remember this folder"）：写入内存集
    /// 并落盘，回读确认持久化成功——落盘失败即 Err，调用方不得静默降级。
    pub fn trust(&self, dir: &Path) -> Result<(), String> {
        self.inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .trust(dir);
        if load_persisted_trusted_folders().contains(&dir.to_path_buf()) {
            Ok(())
        } else {
            Err(format!("persist trusted folder {} failed", dir.display()))
        }
    }
}

/// exec 自动放行档的会话敏感路径门禁（审计 2026-10-09 复核）。
///
/// 命令词元与 `cwd` **一律按该次命令的实际落点解析**：给了 `cwd` 就锚 `cwd`，
/// 否则锚会话工作区。旧实现只看含 `/`/`\` 的词元、且按工作区解析，于是
/// `cwd=<sessions 目录>` + `cat messages.jsonl` 这种形态既不解析 cwd、词元也过不了
/// 分隔符过滤——会话历史可在 WorkspaceWrite/SandboxRun 档被静默读出。口径对齐
/// Codex 不变量「`:workspace_roots` 的落点依据是该命令的 cwd，不是 server cwd」。
///
/// 命中只回退到常规审批（多弹一次窗），不影响命令本身能否执行。
fn exec_hits_self_administration_paths(invocation: &ToolInvocation, workspace_root: &Path) -> bool {
    let base = invocation
        .args
        .get("workdir")
        .and_then(|value| value.as_str())
        .filter(|cwd| !cwd.trim().is_empty())
        .map(|cwd| crate::permission::resolve_target_path_in(PathBuf::from(cwd), workspace_root))
        .unwrap_or_else(|| workspace_root.to_path_buf());
    if crate::permission::is_self_administration_path(&base) {
        return true;
    }
    crate::permission::exec_argument_tokens(&invocation.args)
        .into_iter()
        .map(|token| crate::permission::resolve_target_path_in(PathBuf::from(token), &base))
        .any(|path| crate::permission::is_self_administration_path(&path))
}

#[cfg(test)]
mod tests {
    /// v4.10 P5-3 §4.2 反证（spec Red→Green 契约 2）：两份 `TrustedFolderStore`
    /// 实例互不串台。旧进程级全局（懒加载单例）会让 A 的 trust 立刻出现在
    /// B 的快照里——本用例对新实现必绿、对旧全局必红。
    ///
    /// `load_default()`/`trust()` 都落在 `{data_dir}/sessions//trusted_folders.json`，
    /// 本用例串行独占 `QAQH_DATA_DIR` 隔离真实用户信任文件。
    #[test]
    fn trusted_folder_store_isolated_per_service_instance() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().expect("isolated data root");
        let previous = std::env::var_os("QAQH_DATA_DIR");
        // SAFETY: 与用例末尾的还原配对，本用例独占该变量（ENV_LOCK 串行）。
        unsafe { std::env::set_var("QAQH_DATA_DIR", root.path().join(".qaqh")) };

        let store_a = super::TrustedFolderStore::load_default();
        let store_b = super::TrustedFolderStore::load_default();

        let dir_a = std::env::temp_dir().join("qaqh-trusted-store-isolation-a");
        std::fs::create_dir_all(&dir_a).expect("create dir_a");
        store_a
            .trust(&dir_a)
            .expect("trust(dir_a) must persist and verify");

        assert!(
            store_a.snapshot().contains(&dir_a),
            "store A must see its own trust write"
        );
        assert!(
            !store_b.snapshot().contains(&dir_a),
            "store B must never observe store A's trust decision (old GLOBAL_TRUSTED leaked across instances)"
        );

        // B 拒绝无授权访问的判据与 needs_permission 同源：快照里没有该目录
        // 即不构成信任。这里直接断言快照口径（沙箱可信根由同一快照喂入）。
        let dir_b = std::env::temp_dir().join("qaqh-trusted-store-isolation-b");
        std::fs::create_dir_all(&dir_b).expect("create dir_b");
        store_b.trust(&dir_b).expect("trust(dir_b) must persist");
        assert!(store_b.snapshot().contains(&dir_b));
        assert!(store_a.snapshot().contains(&dir_a));
        assert!(!store_a.snapshot().contains(&dir_b));

        match previous {
            Some(value) => unsafe {
                // SAFETY: 测试收尾期单线程恢复 QAQH_DATA_DIR；ENV_LOCK 已保证无并发读者。
                std::env::set_var("QAQH_DATA_DIR", value)
            },
            None => unsafe {
                // SAFETY: 同上——单线程测试内移除，恢复进场前状态。
                std::env::remove_var("QAQH_DATA_DIR")
            },
        }
    }


    /// exec 分类自动放行的前置条件：**该次 launch 计划**能解析到写强制后端。
    ///
    /// 只有 Windows 接了这个后端（`exec_backend_enforces_write_isolation` 在
    /// 非 Windows 恒 false），所以判据是「能力位 ∧ 平台已接线」。只看能力位
    /// 会在 Linux+bubblewrap 上误判成「应当放行」。
    fn exec_write_isolation_wired() -> bool {
        qaqh_sandbox::SandboxCapabilities::detect().filesystem_write_isolation
    }

    /// 平台上**实际可写强制**的后端（v4.9 P4-4 平台中立化）：测试原先硬编码
    /// WindowsToken，在 Linux（landlock 已接线）上恒不晋升 → 正向分支必挂。
    fn platform_enforcing_backend() -> qaqh_sandbox::SandboxBackend {
        #[cfg(windows)]
        {
            qaqh_sandbox::SandboxBackend::WindowsToken
        }
        #[cfg(not(windows))]
        {
            qaqh_sandbox::SandboxBackend::LinuxLandlockSeccomp
        }
    }
    use super::*;
    use crate::permission::PermissionRisk;

    #[test]
    fn approval_challenge_preserves_backend_risk_and_consequence() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-risk");
        let invocation = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-a".into(),
            tool_name: "write".into(),
            args: serde_json::json!({ "path": workspace.join("src/lib.rs") }),
            category: crate::permission::ToolCategory::Write,
        };

        let Admission::ApprovalRequired(challenge) =
            admit(invocation, 1, &workspace, &HashSet::new())
        else {
            panic!("level 1 write must require approval");
        };

        assert_eq!(challenge.risk(), PermissionRisk::Medium);
        assert_eq!(
            challenge.consequence(),
            "Changes files inside the current workspace."
        );
    }

    #[test]
    fn exec_read_only_auto_approves_only_under_write_enforced_sandbox() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-exec-class");
        let invocation = |command: &str, shell: Option<&str>| ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": command,
                "shell": shell,
            }),
            category: crate::permission::ToolCategory::Exec,
        };
        let write_enforced = exec_write_isolation_wired();
        let ctx_for = |invocation: ToolInvocation, backend: qaqh_sandbox::SandboxBackend| {
            let mut context = legacy_tool_call_context(
                &invocation,
                crate::permission::PermissionLevel::WorkspaceWrite as u8,
                &workspace,
            );
            context.sandbox_spec.backend = backend;
            context
        };
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));

        // WorkspaceWrite 档：只读分类命中 + 后端确实解析到 sbx → 凭证带
        // SandboxClassified；平台无写强制时保持常规审批（fail-closed）。
        let inv = invocation("rg foo src", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        if write_enforced {
            let Admission::Authorized(proof) = admission else {
                panic!(
                    "classified read-only exec must auto-approve under workspace-write: {}",
                    qaqh_sandbox::SandboxCapabilities::detect().detail
                );
            };
            assert_eq!(proof.grant(), GrantKind::SandboxClassified);
        } else {
            assert!(asks(admission));
        }

        // 审计 F1/P0 回归锁：后端为 None（无写强制后端）= 不得自动放行
        let inv = invocation("rg foo src", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, qaqh_sandbox::SandboxBackend::None),
            &HashSet::new(),
        );
        assert!(asks(admission));

        // Auto 后端已晋升（WindowsRedirect / WindowsToken / LinuxBubblewrap）：
        // 写强制成立时同样自动放行
        let inv = invocation("rg foo src", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, qaqh_sandbox::SandboxBackend::Auto),
            &HashSet::new(),
        );
        if write_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }

        // deny 形态（递归删除）任何平台都不得自动放行
        let inv = invocation("rm -rf build", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        assert!(asks(admission));

        // pwsh 侧非 deny 命令在写强制沙箱内自动放行（越界写由内核 DACL 拦截并回流导流文案）
        let inv = invocation("Get-ChildItem src", Some("pwsh"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        if write_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }

        // 显式请求提权（with_escalated_permissions: true）必须弹审批并携带 justification
        let escalated_inv = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec-esc".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": "Get-ChildItem src",
                "shell": "pwsh",
                "with_escalated_permissions": true,
                "justification": "Need global package cache write access",
            }),
            category: crate::permission::ToolCategory::Exec,
        };
        let admission = admit_with_context(
            escalated_inv.clone(),
            &ctx_for(escalated_inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        let Admission::ApprovalRequired(challenge) = admission else {
            panic!("with_escalated_permissions=true must always require user approval");
        };
        assert_eq!(
            challenge.justification().as_deref(),
            Some("Need global package cache write access")
        );

        // 命令文本引用会话历史文件（真实平台 sessions 目录）：2026-10 起
        // 会话数据不再入门禁（只保护自身管理面）——写强制平台按只读分类
        // 自动放行，无强制平台保持常规审批。
        let session_log = qaqh_types::platform::sessions_dir().join("messages.jsonl");
        let inv = invocation(&format!("cat {}", session_log.display()), Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        if write_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }
    }

    /// 纯函数锁（与平台能力无关）：门禁必须按**该次命令的 cwd** 解析词元。
    ///
    /// 2026-10 起受保护的只剩自身管理面（config / profiles / secrets /
    /// daemon.json）；会话数据不再入门禁，所以这里用 `secrets.toml` 做探针。
    #[test]
    fn exec_sensitive_guard_resolves_tokens_against_command_cwd() {
        let workspace = std::env::temp_dir().join("qaqh-exec-sensitive-base");
        let data_dir = qaqh_types::platform::data_dir();
        let invocation = |command: &str, cwd: Option<String>| ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-sensitive".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({ "cmd": command, "shell": "bash", "workdir": cwd }),
            category: crate::permission::ToolCategory::Exec,
        };
        let data_text = data_dir.to_string_lossy().into_owned();

        assert!(
            exec_hits_self_administration_paths(
                &invocation("cat secrets.toml", Some(data_text.clone())),
                &workspace
            ),
            "cwd 落在数据根时，相对文件名必须命中自身管理面门禁"
        );
        assert!(
            exec_hits_self_administration_paths(
                &invocation(&format!("cat {data_text}/secrets.toml"), None),
                &workspace
            ),
            "绝对路径词元照常命中"
        );
        assert!(
            !exec_hits_self_administration_paths(&invocation("cat secrets.toml", None), &workspace),
            "普通工作区内的相对读不得误伤"
        );
    }

    /// 回归锁（审计 2026-10-09 复核）：exec 的 `cwd` 落在会话数据根内时，
    /// 命令里用**相对文件名**读历史也不得自动放行。旧门禁只扫含分隔符的词元
    /// 并按工作区解析，`cwd=<sessions dir>` + `cat messages.jsonl` 两头都漏。
    #[test]
    fn exec_cwd_in_session_dir_blocks_auto_approve_even_for_relative_reads() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-exec-cwd");
        let sessions_dir = qaqh_types::platform::sessions_dir();
        let invocation = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec-cwd".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": "cat messages.jsonl",
                "shell": "bash",
                "workdir": sessions_dir.to_string_lossy(),
            }),
            category: crate::permission::ToolCategory::Exec,
        };
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));
        for level in [
            crate::permission::PermissionLevel::WorkspaceWrite as u8,
            crate::permission::PermissionLevel::SandboxRun as u8,
        ] {
            let mut context = legacy_tool_call_context(&invocation, level, &workspace);
            context.sandbox_spec.backend = qaqh_sandbox::SandboxBackend::WindowsToken;
            let admission = admit_with_context(invocation.clone(), &context, &HashSet::new());
            assert!(
                asks(admission),
                "level {level}: cwd 指向会话数据根时必须弹审批"
            );
        }
    }

    /// 对照面：同一只读命令落在普通工作区，门禁不得误伤（有写强制时仍
    /// 走自动放行；无写强制的平台保持常规审批）。
    #[test]
    fn exec_cwd_inside_workspace_keeps_classified_auto_approve() {
        if !exec_write_isolation_wired() {
            return;
        }
        let workspace = std::env::temp_dir().join("qaqh-authorization-exec-cwd-ok");
        let invocation = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec-cwd-ok".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": "cat messages.jsonl",
                "shell": "bash",
                "workdir": workspace.join("src").to_string_lossy(),
            }),
            category: crate::permission::ToolCategory::Exec,
        };
        let mut context = legacy_tool_call_context(
            &invocation,
            crate::permission::PermissionLevel::WorkspaceWrite as u8,
            &workspace,
        );
        context.sandbox_spec.backend = platform_enforcing_backend();
        let Admission::Authorized(proof) =
            admit_with_context(invocation, &context, &HashSet::new())
        else {
            panic!("工作区内 cwd 的只读分类 exec 必须自动放行");
        };
        assert_eq!(proof.grant(), GrantKind::SandboxClassified);
    }

    #[test]
    fn sandbox_run_tier_auto_runs_exec_but_keeps_deny_net_and_session_gates() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-sandbox-run");
        let invocation = |tool: &str,
                          category: crate::permission::ToolCategory,
                          args: serde_json::Value| ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-sandbox-run".into(),
            tool_name: tool.into(),
            args,
            category,
        };
        let write_enforced = exec_write_isolation_wired();
        let tier = crate::permission::PermissionLevel::SandboxRun as u8;
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));
        let ctx_for = |invocation: ToolInvocation, backend: qaqh_sandbox::SandboxBackend| {
            let mut context = legacy_tool_call_context(&invocation, tier, &workspace);
            context.sandbox_spec.backend = backend;
            context
        };

        // pwsh 无法判定形态 → 沙箱优先自动放行（写强制平台上）；无强制平台回退审批
        let inv = invocation(
            "exec_command",
            crate::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "Get-ChildItem src", "shell": "pwsh" }),
        );
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        if write_enforced {
            let Admission::Authorized(proof) = admission else {
                panic!("sandbox-run tier must auto-run unclassified exec under enforced sandbox");
            };
            assert_eq!(proof.grant(), GrantKind::SandboxClassified);
        } else {
            assert!(asks(admission));
        }

        // 审计 F1/P0 回归锁：Auto **未晋升**到写强制后端 = 实际 plain spawn =
        // 不得自动放行；晋升了则按 SandboxRun 档自动放行（平台事实分支）。
        let inv = invocation(
            "exec_command",
            crate::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "Get-ChildItem src", "shell": "pwsh" }),
        );
        let auto_context = ctx_for(inv.clone(), qaqh_sandbox::SandboxBackend::Auto);
        let auto_enforced =
            qaqh_sandbox::exec_backend_enforces_write_isolation(&auto_context.sandbox_spec);
        let admission = admit_with_context(inv, &auto_context, &HashSet::new());
        if auto_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }

        // deny 形态与网络面任何平台都保持审批
        let inv = invocation(
            "exec_command",
            crate::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "rm -rf build", "shell": "bash" }),
        );
        assert!(asks(admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        )));
        let inv = invocation(
            "exec_command",
            crate::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "curl http://x.example", "shell": "bash" }),
        );
        assert!(asks(admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        )));
        assert!(asks(admit(
            invocation(
                "web_fetch",
                crate::permission::ToolCategory::Net,
                serde_json::json!({ "url": "http://x.example" }),
            ),
            tier,
            &workspace,
            &HashSet::new(),
        )));

        // 会话历史文件经命令文本引用：2026-10 起会话数据不再入门禁——
        // 写强制平台按 SandboxRun 档自动放行，无强制平台保持审批。
        let session_log = qaqh_types::platform::sessions_dir().join("messages.jsonl");
        let inv = invocation(
            "exec_command",
            crate::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": format!("cat {}", session_log.display()), "shell": "bash" }),
        );
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        if write_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }

        // 平台无写强制时 pwsh 分支已断言审批；有强制时 above 分支已断言自动
    }

    // ── 子代理沙箱（方案 B）──

    fn invoke_with_sandbox(
        sandbox: SandboxMode,
        tool: &str,
        args: serde_json::Value,
        ws: &std::path::Path,
        category: crate::permission::ToolCategory,
    ) -> Admission {
        let invocation = ToolInvocation {
            session_id: "sub-a".into(),
            call_id: "call-s".into(),
            tool_name: tool.into(),
            args,
            category,
        };
        let mut context = legacy_tool_call_context(&invocation, 1, ws);
        context.sandbox = sandbox;
        admit_with_context(invocation, &context, &HashSet::new())
    }

    fn invoke(
        tool: &str,
        args: serde_json::Value,
        ws: &std::path::Path,
        category: crate::permission::ToolCategory,
    ) -> Admission {
        invoke_with_sandbox(SandboxMode::Subagent, tool, args, ws, category)
    }

    #[test]
    fn sandbox_auto_approves_workspace_file_ops_even_at_level_1() {
        let ws = std::env::temp_dir().join("qaqh-sandbox-a");
        // workspace 内写：Level 1 本应 AskUser，沙箱下自动批准。
        let admission = invoke(
            "write",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::permission::ToolCategory::Write,
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "expected authorized"
        );
        // workspace 内读：同样自动。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::permission::ToolCategory::Read,
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "expected authorized"
        );
    }

    #[test]
    fn sandbox_denies_cross_workspace_access() {
        let ws = std::env::temp_dir().join("qaqh-sandbox-b");
        let outside = std::env::temp_dir().join("qaqh-sandbox-b-outside");
        let admission = invoke(
            "write",
            serde_json::json!({ "path": outside.join("secret.txt") }),
            &ws,
            crate::permission::ToolCategory::Write,
        );
        match admission {
            Admission::Denied(reason) => {
                assert!(reason.contains("sandbox"), "{reason}");
            }
            _other => panic!("cross-workspace write must be denied, got non-denied"),
        }
        // 2026-10-15 读自由对齐（S3 改判）：跨 workspace 读不再拒绝——
        // 子代理与主代理共享读自由；敏感路径守卫仍在前先行拦截。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": outside.join("secret.txt") }),
            &ws,
            crate::permission::ToolCategory::Read,
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "cross-workspace read must be auto-approved in sandbox (读自由对齐), got non-authorized"
        );
    }

    #[test]
    fn sandbox_approves_workspace_relative_paths() {
        // `read` 的路径契约允许工作区相对路径（`qaqh-file-tools/src/file_query.rs:20`
        // "workspace-relative or absolute"），授权侧按同一基准解析
        // （`admit_with_context` 经 `extract_target_paths_in(..., workspace_root)`）。
        let ws = std::env::temp_dir().join("qaqh-sandbox-rel");
        for (tool, category) in [
            ("read", crate::permission::ToolCategory::Read),
            ("write", crate::permission::ToolCategory::Write),
        ] {
            let admission = invoke(
                tool,
                serde_json::json!({ "path": "src/main.rs" }),
                &ws,
                category,
            );
            assert!(
                matches!(admission, Admission::Authorized(_)),
                "{tool} with a workspace-relative path must be authorized in sandbox"
            );
        }
        // 读自由对齐：读侧 `..` 逃逸不再拒绝，与主代理共享读自由。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": "../qaqh-sandbox-escape.txt" }),
            &ws,
            crate::permission::ToolCategory::Read,
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "relative read escaping the workspace must be authorized (读自由对齐)"
        );
        // 写侧 `..` 逃逸仍然拒——跨区写是真实的线。
        let admission = invoke(
            "write",
            serde_json::json!({ "path": "../qaqh-sandbox-escape.txt" }),
            &ws,
            crate::permission::ToolCategory::Write,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("relative write escaping the workspace must stay denied"),
        }
    }

    #[test]
    fn sandbox_allows_file_ops_when_workspace_is_unset() {
        // 会话未绑定工作区（`""` / `"."`）：没有「区外」可言，文件读写放行——
        // 大多数 coding agent 允许不选目录，不设工作区也必须能用。
        // exec / 网络 / MCP 不依赖工作区，仍然一律拒。
        let anywhere = std::env::temp_dir().join("qaqh-sandbox-nounset-any.txt");
        for ws in [PathBuf::from(""), PathBuf::from(".")] {
            for (tool, category) in [
                ("read", crate::permission::ToolCategory::Read),
                ("write", crate::permission::ToolCategory::Write),
            ] {
                let admission =
                    invoke(tool, serde_json::json!({ "path": anywhere }), &ws, category);
                assert!(
                    matches!(admission, Admission::Authorized(_)),
                    "{tool} must not be confined when the workspace is unset ({ws:?})"
                );
            }
        }
        for (tool, category) in [
            ("exec_command", crate::permission::ToolCategory::Exec),
            ("web_fetch", crate::permission::ToolCategory::Net),
        ] {
            let admission = invoke(
                tool,
                serde_json::json!({ "cmd": "whoami" }),
                &PathBuf::from("."),
                category,
            );
            assert!(
                matches!(admission, Admission::Denied(_)),
                "{tool} must stay denied in sandbox even when the workspace is unset"
            );
        }
    }

    #[test]
    fn sandbox_denies_self_administration_files_even_when_workspace_is_unset() {
        // 放宽「未设置工作区」不能顺带打开自我提权面：配置 / 凭据在任何情况下
        // 都不给子代理读（沙箱没有审批通道，只能拒）。会话数据不在此列。
        let secret = qaqh_types::platform::config_path();
        let admission = invoke(
            "read",
            serde_json::json!({ "path": secret }),
            &PathBuf::from("."),
            crate::permission::ToolCategory::Read,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("self-administration files must stay denied in sandbox"),
        }
    }

    #[test]
    fn main_agent_reads_outside_workspace_auto_approve_at_every_tier() {
        // 2026-10-05 读自由规则：读取完全不受工作区限制——主代理在 read-only /
        // workspace-write 档下读工作区外路径不再弹审批（敏感路径守卫仍在前）。
        let ws = std::env::temp_dir().join("qaqh-read-free-ws");
        let outside = std::env::temp_dir().join("qaqh-read-free-outside");
        for level in [1u8, 2, 3] {
            let admission = admit(
                ToolInvocation {
                    session_id: "seed-readfree".into(),
                    call_id: format!("call-readfree-{level}"),
                    tool_name: "read".into(),
                    args: serde_json::json!({ "path": outside.join("notes.txt") }),
                    category: crate::permission::ToolCategory::Read,
                },
                level,
                &ws,
                &HashSet::new(),
            );
            assert!(
                matches!(admission, Admission::Authorized(_)),
                "level {level} read outside workspace must auto-approve, got non-authorized"
            );
        }
    }

    #[test]
    fn sandbox_denies_exec_and_net() {
        let ws = std::env::temp_dir().join("qaqh-sandbox-c");
        for (tool, args) in [
            ("exec_command", serde_json::json!({ "cmd": "whoami" })),
            (
                "web_fetch",
                serde_json::json!({ "url": "https://example.com" }),
            ),
        ] {
            let category = if tool == "exec_command" {
                crate::permission::ToolCategory::Exec
            } else {
                crate::permission::ToolCategory::Net
            };
            let admission = invoke(tool, args, &ws, category);
            assert!(
                matches!(admission, Admission::Denied(_)),
                "{tool} must be denied in sandbox, got non-denied"
            );
        }
    }

    #[test]
    fn non_sandbox_still_requires_approval() {
        // 未启用沙箱：read-only 档写仍需审批（主代理行为不受影响）。
        let ws = std::env::temp_dir().join("qaqh-sandbox-d");
        let admission = invoke_with_sandbox(
            SandboxMode::Main,
            "write",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::permission::ToolCategory::Write,
        );
        assert!(
            matches!(admission, Admission::ApprovalRequired(_)),
            "non-sandbox must keep approval path"
        );
    }
}
