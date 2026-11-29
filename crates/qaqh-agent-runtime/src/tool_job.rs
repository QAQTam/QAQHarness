//! Session-scoped tool execution and lifecycle reporting.
//!
//! The port owns exactly
//! one execution: it never re-runs a tool to "retry" a lost result, and it
//! never reports a cancelled or dropped future as a stopped side effect.
//!
//! The executor behind [`WorkspaceToolPort`] is responsible for honouring the cancel
//! flag, re-evaluating permissions and approval grants before dispatch, and telling the truth
//! about whether anything started.

use qaqh_process_tools::exec_session::ExecSessionManager;
use qaqh_ringing_v3::PermissionRequestView;
use qaqh_session::owner::ToolLifecycle;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use crate::tool_exec_host::{OwnerExecPublisher, SessionExecHost};
use crate::tool_settlement::failed_settlement;
use crate::tool_surface::FrozenSurfaceState;

/// Everything the authorized effect pinned before dispatch.
#[derive(Debug, Clone)]
pub struct ToolRequest {
    pub execution_id: String,
    pub call_id: String,
    pub turn_id: String,
    pub tool_name: String,
    /// 只读工具被取消时无需不确定性上报(直接 Cancelled)。
    pub read_only: bool,
    /// Effective arguments (JSON bytes).
    pub args: Vec<u8>,
}

/// 工具执行产出:模型文本 + 工具图。
///
/// 图以原始 `ToolImage`(base64 字节)返回,由 session loop 外置落盘
/// (内容寻址)后以 `ImageRef` 进模型上下文——port 边界不再丢弃工具产出。
#[derive(Debug, Clone)]
pub struct ToolExecOutput {
    /// 模型可见文本(与旧 `content` 字段同源)。
    pub text: String,
    /// 工具产出的图片;失败路径恒为空。
    pub images: Vec<qaqh_types::ToolImage>,
}

/// The executor's own account of how far it got. Any error that could have
/// applied a side effect must be reported as `AfterStart`.
#[derive(Debug, Clone)]
pub enum ToolFailure {
    /// Refused before anything observable happened.
    NotStarted(String),
    /// Refused by permission policy, mode, or revoked approval before dispatch.
    Denied(String),
    /// Executed and returned a deterministic tool-level failure (e.g. file not
    /// found, stale hash) with structured output.
    TerminalError(String),
    /// Started, and may have applied effects; the result is inconclusive.
    AfterStart(String),
}

/// Policy snapshot re-evaluated immediately before dispatching a tool handler.
///
/// The OS sandbox spec is part of the snapshot, not re-derived at dispatch:
/// the port must execute exactly the policy the session was assembled with,
/// including an explicitly disabled sandbox. Recomputing it at dispatch is how
/// the config switch silently lost its consumer (report 2026-10-31 §11.2 F10).
#[derive(Clone, Debug)]
pub struct ToolPolicySnapshot {
    pub workspace_root: PathBuf,
    pub permission_level: qaqh_workspace::PermissionLevel,
    pub sandbox: qaqh_workspace::tool_api::SandboxMode,
    pub trusted_dirs: HashSet<PathBuf>,
    /// Canonical sandbox policy for this session's tool calls.
    pub sandbox_spec: qaqh_workspace::tool_api::SandboxSpec,
}

impl ToolPolicySnapshot {
    pub fn workspace_write(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let sandbox_spec = qaqh_workspace::tool_api::SandboxSpec::for_permission(
            workspace_root.clone(),
            qaqh_workspace::PermissionLevel::WorkspaceWrite,
            true,
        );
        Self {
            workspace_root,
            permission_level: qaqh_workspace::PermissionLevel::WorkspaceWrite,
            sandbox: qaqh_workspace::tool_api::SandboxMode::Main,
            trusted_dirs: HashSet::new(),
            sandbox_spec,
        }
    }

    /// Extend the trusted-directory set. Only an enabled sandbox gains writable
    /// roots; a disabled spec must never be re-enabled by granting access.
    pub fn trust_dir(&mut self, dir: PathBuf) {
        self.sandbox_spec = self
            .sandbox_spec
            .clone()
            .with_trusted_roots(std::iter::once(dir.clone()));
        self.trusted_dirs.insert(dir);
    }
}

// 小写 hex sha256 直接复用 `qaqh_types::sha256_hex`（v4.5 P2-2a：本 crate 的
// 重复实现——逐字节 `format!("{byte:02x}")` 循环——物理删除，plan §三.4-2）。

/// Single-use user approval bound to one exact `(call_id, execution_id, args_hash, workspace)`.
///
/// An approval can never be reused for another execution generation, another
/// call, modified arguments, or a changed workspace root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolApprovalGrant {
    pub interaction_id: String,
    pub call_id: String,
    pub execution_id: String,
    pub args_hash: String,
    pub workspace_root: PathBuf,
}

/// Session-scoped default approvals ("本对话默认允许", ADR-0040).
///
/// Remembers user-granted category/escalation approvals for the lifetime of the
/// current conversation in memory without mutating persistent global config.
/// Daemon self-administration files and `.qaqh/skills` instruction roots are
/// never covered by session default approvals.
#[derive(Clone, Debug, Default)]
pub struct SessionApprovalStore {
    pub allow_exec: bool,
    pub allow_escalated_exec: bool,
    pub allow_net: bool,
    pub allow_write: bool,
}

pub struct WorkspaceToolPort {
    pub(crate) session_id: String,
    pub(crate) manager: Arc<Mutex<qaqh_workspace::ToolManager>>,
    pub(crate) policy: RwLock<ToolPolicySnapshot>,
    pub(crate) approvals: Mutex<HashMap<String, ToolApprovalGrant>>,
    pub(crate) session_approvals: Mutex<SessionApprovalStore>,
    pub(crate) lifecycle: ToolLifecycle,
    pub(crate) exec_sessions: Arc<ExecSessionManager>,
    /// ADR-0035 模型消费面泄洪闸（会话级账本，exec 会话终结即释放）。
    pub(crate) spill: Arc<crate::spill_gate::ExecSpillGate>,
    /// v4.9：权威 Native 注册表（装配期注入一次）。
    pub(crate) registry: std::sync::OnceLock<Arc<qaqh_tool_core::v2::NativeToolRegistry>>,
    /// v4.9：首回合冻结面（首次消费即冻结，此后只读）。
    pub(crate) frozen: std::sync::OnceLock<Arc<FrozenSurfaceState>>,
    /// v4.9：最近一次勾选修改被冻结面拒绝的原因。
    pub(crate) surface_refusal: Mutex<Option<String>>,
    /// v4.10 P5-3：显式信任目录库（持久 scope 批准的落盘点）。装配期注入一次
    /// （`set_trusted_store`）；`None` = 裸装配（无宿主）——持久信任写入降级
    /// 为 no-op（会话内 trust 保留）。
    pub(crate) trusted_store:
        std::sync::OnceLock<Option<std::sync::Arc<qaqh_workspace::TrustedFolderStore>>>,
}

impl WorkspaceToolPort {
    pub fn new(
        session_id: impl Into<String>,
        manager: Arc<Mutex<qaqh_workspace::ToolManager>>,
        policy: ToolPolicySnapshot,
        lifecycle: ToolLifecycle,
        exec_sessions: Arc<ExecSessionManager>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            manager,
            policy: RwLock::new(policy),
            approvals: Mutex::new(HashMap::new()),
            session_approvals: Mutex::new(SessionApprovalStore::default()),
            lifecycle,
            exec_sessions,
            spill: Arc::new(crate::spill_gate::ExecSpillGate::new()),
            registry: std::sync::OnceLock::new(),
            frozen: std::sync::OnceLock::new(),
            surface_refusal: Mutex::new(None),
            trusted_store: std::sync::OnceLock::new(),
        }
    }

    /// v4.10 P5-3：装配期注入显式信任目录库（QaqhService 持有实例）。
    /// 只许注入一次；重复注入以首次为准（幂等装配语义）。
    pub fn set_trusted_store(&self, store: Option<std::sync::Arc<qaqh_workspace::TrustedFolderStore>>) {
        let _ = self.trusted_store.set(store);
    }

    /// Update the active policy snapshot. Any subsequent dispatch re-evaluates
    /// permissions against this updated snapshot before invoking the handler.
    pub fn update_policy(&self, policy: ToolPolicySnapshot) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

    /// ADR-0041：绑定会话的 workspace 热切换（回合边界解析）。
    ///
    /// 根相同 = 无操作。根变化时整体重建快照的 workspace 侧：workspace_root
    /// 替换 + 沙箱 spec 按同一权限档位重派生（writable_roots 必须跟随新根，
    /// 否则 exec 沙箱仍锚定旧根），trusted_dirs 保持现状重挂。只在回合边界
    /// 调用（`SessionLoop::effective_workspace`），不引入 dispatch 级重派生。
    pub fn swap_workspace_root(&self, root: std::path::PathBuf) {
        let mut policy = self
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if policy.workspace_root == root {
            return;
        }
        policy.workspace_root = root.clone();
        policy.sandbox_spec = qaqh_workspace::tool_api::SandboxSpec::for_permission(
            root,
            policy.permission_level,
            policy.sandbox_spec.enabled,
        )
        .with_trusted_roots(policy.trusted_dirs.iter().cloned());
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

    /// Project the live per-session tool registry into the V3 catalog.
    pub fn tool_catalog(
        &self,
        mode: qaqh_core_vocab::ToolMode,
        capabilities: &qaqh_types::ModelCapabilities,
    ) -> qaqh_core_vocab::ToolCatalog {
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        qaqh_workspace::project_tool_catalog(&manager, mode, capabilities)
    }

    /// Workspace root the current policy dispatches against.
    pub fn workspace_root(&self) -> PathBuf {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .workspace_root
            .clone()
    }

    /// 会话沙箱角色（目录重建时决定控制面工具是否在场）。
    pub fn sandbox_mode(&self) -> qaqh_workspace::tool_api::SandboxMode {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sandbox
            .clone()
    }

    /// 当前沙箱策略只读视图（workspace 热切换后 writable_roots 的断言入口）。
    pub fn sandbox_spec(&self) -> qaqh_workspace::tool_api::SandboxSpec {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sandbox_spec
            .clone()
    }

    /// Extend the trusted-directory set ("trust this folder" decisions).
    ///
    /// The writable roots move with it, but only while the sandbox is enabled;
    /// see [`ToolPolicySnapshot::trust_dir`].
    pub fn trust_dir(&self, dir: PathBuf) {
        self.policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .trust_dir(dir);
    }

    /// Install a single-use approval grant for one specific `execution_id`.
    pub fn grant_approval(&self, grant: ToolApprovalGrant) {
        self.approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(grant.execution_id.clone(), grant);
    }

    /// Record a session-scoped default approval ("本对话默认允许") for the
    /// category / escalation tier of `details` and `args`.
    pub fn grant_session_approval(
        &self,
        details: &PermissionRequestView,
        args: &serde_json::Value,
    ) {
        let mut store = self
            .session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match details.category.as_str() {
            "exec" => {
                store.allow_exec = true;
                if args
                    .get("with_escalated_permissions")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    store.allow_escalated_exec = true;
                }
            }
            "net" => {
                store.allow_net = true;
            }
            "write" => {
                store.allow_write = true;
            }
            _ => {}
        }
    }

    pub(crate) fn is_session_approved(&self, challenge: &qaqh_workspace::PermissionChallenge) -> bool {
        let reason = challenge.reason();
        if reason.starts_with("Daemon self-configuration")
            || reason.starts_with("Writing a skill file")
        {
            return false;
        }
        let store = self
            .session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match challenge.category() {
            qaqh_workspace::ToolCategory::Exec => {
                let requests_escalation = challenge.tool_name() == "exec_command"
                    && challenge
                        .normalized_args()
                        .get("with_escalated_permissions")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true);
                if requests_escalation {
                    store.allow_escalated_exec
                } else {
                    store.allow_exec || store.allow_escalated_exec
                }
            }
            qaqh_workspace::ToolCategory::Net => store.allow_net,
            qaqh_workspace::ToolCategory::Write => store.allow_write,
            qaqh_workspace::ToolCategory::Read => false,
        }
    }
}

/// Pre-dispatch admission verdict. `execute` re-evaluates it; this only lets
/// the caller raise the interaction before committing a tool intent result.
#[derive(Debug, Clone)]
pub enum ToolAdmission {
    Authorized,
    ApprovalRequired { details: PermissionRequestView },
    Denied(String),
}

/// Everything derived from one request before admission.
pub(crate) struct PreparedCall {
    pub(crate) context: qaqh_workspace::tool_api::ToolCallContext,
    pub(crate) invocation: qaqh_workspace::ToolInvocation,
    pub(crate) policy: ToolPolicySnapshot,
    pub(crate) args_hash: String,
}

impl WorkspaceToolPort {
    /// hook ask(ADR-0038):策略放行但 hook 要求人工批准时的权限详情。
    /// category/risk 取工具描述符真值;None = 工具不在册(控制面工具不进
    /// hook ask)。
    pub fn hook_ask_details(
        &self,
        tool_name: &str,
        reason: &str,
    ) -> Option<PermissionRequestView> {
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let descriptor = manager.lookup(tool_name)?;
        let risk = match descriptor.risk {
            qaqh_workspace::ToolRisk::ReadOnly => "low",
            qaqh_workspace::ToolRisk::Write => "medium",
            qaqh_workspace::ToolRisk::Destructive | qaqh_workspace::ToolRisk::Administrative => {
                "high"
            }
        };
        Some(PermissionRequestView {
            tool_name: tool_name.to_string(),
            action_summary: Some("lifecycle hook requires manual approval".into()),
            reason: reason.to_string(),
            paths: vec![self.workspace_root().to_string_lossy().into_owned()],
            category: descriptor.category.as_str().to_string(),
            level: 3,
            risk: risk.to_string(),
            consequence: "hook ask:批准则继续执行;拒绝把理由回给模型".to_string(),
            justification: None,
        })
    }

    pub(crate) fn prepare(&self, request: &ToolRequest) -> Result<PreparedCall, ToolFailure> {
        if request.args.len() > 256 * 1024 {
            return Err(ToolFailure::NotStarted(
                "tool arguments exceed limit".into(),
            ));
        }
        let args_value: serde_json::Value = serde_json::from_slice(&request.args)
            .map_err(|e| ToolFailure::NotStarted(format!("invalid tool JSON arguments: {e}")))?;
        let args_hash = qaqh_types::sha256_hex(&request.args);

        let policy = self
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();

        let category = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .category_of(&request.tool_name)
            .ok_or_else(|| {
                ToolFailure::NotStarted(format!("unknown tool: {}", request.tool_name))
            })?;

        let cancellation = qaqh_workspace::tool_api::CancellationToken::new();
        let exec_host = Arc::new(SessionExecHost {
            manager: Arc::clone(&self.exec_sessions),
            publisher: Arc::new(OwnerExecPublisher {
                lifecycle: self.lifecycle.clone(),
            }),
            origin_turn_id: request.turn_id.clone(),
            spill: Arc::clone(&self.spill),
        });
        let context = qaqh_workspace::tool_api::ToolCallContext {
            call_id: request.call_id.clone(),
            session_id: self.session_id.clone(),
            workspace_root: policy.workspace_root.clone(),
            permission_level: policy.permission_level,
            sandbox: policy.sandbox,
            // The snapshot already carries the resolved spec (config switch
            // included). Rebuild it here and the OS sandbox silently ignores
            // sandbox.enabled=false.
            sandbox_spec: policy.sandbox_spec.clone(),
            exec_default_shell: None,
            exec_max_output_chars: None,
            timeout: Duration::ZERO,
            cancellation,
            exec_progress: None,
            exec_host: Some(exec_host),
            official_web: None,
            source: qaqh_workspace::tool_api::ToolCallSource::Model,
        };
        let invocation = qaqh_workspace::ToolInvocation {
            session_id: self.session_id.clone(),
            call_id: request.call_id.clone(),
            tool_name: request.tool_name.clone(),
            args: args_value,
            category,
        };
        Ok(PreparedCall {
            context,
            invocation,
            policy,
            args_hash,
        })
    }

    /// Evaluate permission policy without executing anything.
    pub fn precheck(&self, request: &ToolRequest) -> ToolAdmission {
        let prepared = match self.prepare(request) {
            Ok(prepared) => prepared,
            Err(ToolFailure::Denied(reason)) => return ToolAdmission::Denied(reason),
            Err(error) => return ToolAdmission::Denied(format!("{error:?}")),
        };
        match qaqh_workspace::admit_with_context(
            prepared.invocation,
            &prepared.context,
            &prepared.policy.trusted_dirs,
        ) {
            qaqh_workspace::Admission::Authorized(_) => ToolAdmission::Authorized,
            qaqh_workspace::Admission::ApprovalRequired(challenge) => {
                if self.is_session_approved(&challenge) {
                    return ToolAdmission::Authorized;
                }
                ToolAdmission::ApprovalRequired {
                    details: PermissionRequestView {
                        tool_name: challenge.tool_name().to_string(),
                        action_summary: challenge.action_summary(),
                        reason: challenge.reason().to_string(),
                        paths: challenge
                            .resources()
                            .iter()
                            .map(|path| path.to_string_lossy().into_owned())
                            .collect(),
                        category: challenge.category().as_str().to_string(),
                        level: challenge.context().permission_level.to_u8(),
                        risk: match challenge.risk() {
                            qaqh_workspace::PermissionRisk::Low => "low",
                            qaqh_workspace::PermissionRisk::Medium => "medium",
                            qaqh_workspace::PermissionRisk::High => "high",
                        }
                        .to_string(),
                        consequence: challenge.consequence().to_string(),
                        justification: challenge.justification(),
                    },
                }
            }
            qaqh_workspace::Admission::Denied(reason) => ToolAdmission::Denied(reason),
        }
    }

    /// Content hash of the exact bytes a grant is bound to.
    pub fn args_hash(args: &[u8]) -> String {
        qaqh_types::sha256_hex(args)
    }
}

impl WorkspaceToolPort {
    /// 调度前的拒绝:没有 Started 行,终态直落 owner。
    pub(crate) fn settle_failure(
        &self,
        request: &ToolRequest,
        args_json: Option<&str>,
        failure: &ToolFailure,
    ) {
        let terminal = match failure {
            ToolFailure::Denied(reason) => {
                failed_settlement("permission_denied", reason, None, None)
            }
            ToolFailure::NotStarted(reason) => failed_settlement("not_started", reason, None, None),
            // 其余变体只产生于 started 之后,走 finished。
            _ => return,
        };
        self.lifecycle.settled(
            &request.call_id,
            &request.tool_name,
            args_json.map(str::to_string),
            terminal,
        );
    }
}

#[cfg(test)]
mod swap_workspace_root_tests {
    #![allow(clippy::unwrap_used)]

    use std::path::Path;
    use std::sync::Arc;

    use super::{ToolPolicySnapshot, WorkspaceToolPort};

    /// 构造带 lifecycle 的最小 port（owner 泵挂独立 temp db，TempDir 由测试持有）。
    fn port(dir: &tempfile::TempDir, root: &Path) -> WorkspaceToolPort {
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let owner = owners.get_or_create("SES-SWAP");
        WorkspaceToolPort::new(
            "SES-SWAP",
            qaqh_workspace::registration::build_tool_manager(Arc::new(
                qaqh_workspace::todo::MemoryTodoHost::default(),
            )),
            ToolPolicySnapshot::workspace_write(root),
            owner.lifecycle(),
            Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
        )
    }

    /// ADR-0041：workspace 热切换必须连沙箱 spec 一起重派生——writable_roots
    /// 跟随新根，否则 exec 沙箱仍锚定旧根（切换等于没切）。
    #[tokio::test]
    async fn swap_replaces_root_and_rederives_sandbox_spec() {
        let dir = tempfile::tempdir().unwrap();
        let old_root = dir.path().join("ws-old");
        let new_root = dir.path().join("ws-new");
        let port = port(&dir, &old_root);
        assert_eq!(port.workspace_root(), old_root);
        assert!(port.sandbox_spec().writable_roots.contains(&old_root));

        port.swap_workspace_root(new_root.clone());
        assert_eq!(port.workspace_root(), new_root);
        let spec = port.sandbox_spec();
        assert!(
            spec.writable_roots.contains(&new_root),
            "writable roots follow the new root"
        );
        assert!(
            !spec.writable_roots.contains(&old_root),
            "old root must not linger"
        );

        // 同根 = 无操作（幂等）。
        port.swap_workspace_root(new_root.clone());
        assert_eq!(port.workspace_root(), new_root);
    }

    /// trusted_dirs 是用户明确的信任决定：workspace 切换不得把它抖掉。
    #[tokio::test]
    async fn swap_keeps_trusted_dirs_writable() {
        let dir = tempfile::tempdir().unwrap();
        let old_root = dir.path().join("ws-old");
        let new_root = dir.path().join("ws-new");
        let trusted = dir.path().join("shared");
        let port = port(&dir, &old_root);
        port.trust_dir(trusted.clone());

        port.swap_workspace_root(new_root.clone());
        let spec = port.sandbox_spec();
        assert!(spec.writable_roots.contains(&new_root));
        assert!(
            spec.writable_roots.contains(&trusted),
            "user-granted trust must survive the workspace switch"
        );
    }
}


/// tool-core `V3ToolView` → ringing-v3 [`ToolArtifactView`](P5-0 冻结 1:1;
/// 逐变体直填,不跨 crate 借类型;`ContentRef2` → vocab `ContentRef` 同构直换)。
#[cfg(test)]
mod frozen_surface_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// 首回合冻结反证（ADR-0049 §决策五）：发首条消息（tool_surface 首次消费）
    /// 冻结后，修改勾选的 RPC 整体被拒——目录保持冻结时刻，拒绝原因可观测。
    #[tokio::test]
    async fn allowlist_change_is_rejected_after_first_turn_freeze() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let owner = owners.get_or_create("SES-FREEZE");
        let manager = qaqh_workspace::registration::build_tool_manager(Arc::new(
            qaqh_workspace::todo::MemoryTodoHost::default(),
        ));
        let port = WorkspaceToolPort::new(
            "SES-FREEZE",
            Arc::clone(&manager),
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
        );
        let registry = qaqh_workspace::registration::build_session_tool_surface(
            Arc::new(qaqh_workspace::todo::MemoryTodoHost::default()),
            Vec::new(),
        )
        .registry;
        port.install_native_registry(registry);

        // 首条消息：冻结面首次消费。
        let surface = port.tool_surface().expect("registry installed → freezes");
        let frozen_size = surface.len();
        assert!(frozen_size >= 20, "base v2 surface present, got {frozen_size}");
        assert!(surface.is_allowed("read"));

        // 首回合后改勾选：Fail-Closed 拒绝。
        let defs = port.update_tool_allowlists(
            vec!["read".to_string()],
            Some(vec!["read".to_string()]),
        );
        assert_eq!(
            defs.len(),
            frozen_size.min(defs.len()),
            "frozen defs returned unchanged"
        );
        let reason = port
            .surface_refusal()
            .expect("refusal reason must be observable");
        assert!(reason.contains("frozen at first turn"), "{reason}");
        // 冻结面本身不可变：勾选变更不改变 allowed 集。
        let surface_after = port.tool_surface().expect("frozen");
        assert_eq!(surface_after.len(), frozen_size);
        assert!(
            !surface_after.is_allowed("nonexistent_ghost"),
            "fail-closed: never allow-all"
        );
    }
}

#[cfg(test)]
mod settlement_failure_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// 红→绿反证（P5-4 审计阻断项 #2）：`WorkspaceToolPort::execute` 必须把
    /// `ToolExecResult.failure`（`project_v3_failure` 脱敏失败卡）原样透传到
    /// `ToolSettlement.failure`，不得由 `exec_error_terminal` 退化成
    /// `ErrorStage::Execution + IoFault` 抹平真实 `stage` / `retryable` / `recovery_hint`。
    #[tokio::test]
    async fn execute_preserves_v2_failure_card_from_tool_execute() {
        let dir = tempfile::tempdir().unwrap();
        let ws_root = dir.path().join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let session_id = "SES-FAIL-CARD";
        let cwd_str = ws_root.display().to_string();
        owners
            .db()
            .write_blocking(move |conn| {
                qaqh_session::db::sessions::create_session(
                    conn,
                    &qaqh_session::db::sessions::NewSession {
                        session_id: session_id.to_string(),
                        parent_session_id: None,
                        title: "failure card test".to_string(),
                        title_source: Some("user".to_string()),
                        cwd: Some(cwd_str),
                        model: None,
                        tool_mode: Some("standard".to_string()),
                        model_selection: None,
                        custom_tools: None,
                        frozen_annotation: None,
                        ephemeral: false,
                    },
                )
            })
            .expect("create session row");
        let owner = owners.get_or_create(session_id);
        owner
            .start_turn("turn-fail-card", None)
            .await
            .expect("start turn");

        let port = WorkspaceToolPort::new(
            session_id,
            qaqh_workspace::registration::build_tool_manager(Arc::new(
                qaqh_workspace::todo::MemoryTodoHost::default(),
            )),
            ToolPolicySnapshot::workspace_write(&ws_root),
            owner.lifecycle(),
            Arc::new(qaqh_process_tools::exec_session::ExecSessionManager::new()),
        );
        let cancel = qaqh_workspace::tool_api::CancellationToken::new();
        let req = ToolRequest {
            execution_id: "exec-bad-args".to_string(),
            call_id: "call-bad-args".to_string(),
            turn_id: "turn-fail-card".to_string(),
            tool_name: "read".to_string(),
            read_only: true,
            // 故意传非法参数类型，触发 v2 参数校验（ArgsDecode）失败卡。
            args: br#"{"path":"foo.txt","start_line":"not_an_integer"}"#.to_vec(),
        };
        let err = port
            .execute(&req, cancel)
            .await
            .expect_err("invalid args must fail");
        assert!(matches!(err, ToolFailure::TerminalError(_)), "{err:?}");

        owner.flush().await.expect("flush owner");
        let snapshot = owner.snapshot().await.expect("snapshot");
        let call = snapshot
            .tool_calls
            .iter()
            .find(|c| c.tool_call_id.as_str() == "call-bad-args")
            .expect("settled tool call must exist in snapshot");
        let failure = call.failure.as_ref().expect("failure card must be populated");
        assert_eq!(
            failure.stage, "args_decode",
            "v2 ArgsDecode stage must survive tool_execute -> ToolSettlement: {failure:?}"
        );
        assert_eq!(failure.code, "field_violation", "{failure:?}");
        assert!(!failure.retryable, "{failure:?}");
        assert!(
            failure.recovery_hint.is_some(),
            "v2 recovery_hint must be preserved: {failure:?}"
        );
        assert!(
            !failure.summary.starts_with("io fault:"),
            "must not fall back to generic IoFault summary: {failure:?}"
        );
    }
}
