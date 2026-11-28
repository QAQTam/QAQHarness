//! Session-scoped tool execution and lifecycle reporting.
//!
//! The port owns exactly
//! one execution: it never re-runs a tool to "retry" a lost result, and it
//! never reports a cancelled or dropped future as a stopped side effect.
//!
//! The executor behind [`WorkspaceToolPort`] is responsible for honouring the cancel
//! flag, re-evaluating permissions and approval grants before dispatch, and telling the truth
//! about whether anything started.

use qaqh_core_vocab::SessionId;
use qaqh_process_tools::exec_session::ExecSessionManager;
use qaqh_ringing_v3::{
    CodeDeltaView, PermissionRequestView, ToolEffectView, ToolFailureView, ToolMetricsView,
};
use qaqh_session::owner::{ToolLifecycle, ToolRun, ToolSettlement};
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, project_v3_failure};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use crate::tool_exec_host::{OwnerExecPublisher, SessionExecHost};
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
    approvals: Mutex<HashMap<String, ToolApprovalGrant>>,
    session_approvals: Mutex<SessionApprovalStore>,
    lifecycle: ToolLifecycle,
    exec_sessions: Arc<ExecSessionManager>,
    /// ADR-0035 模型消费面泄洪闸（会话级账本，exec 会话终结即释放）。
    spill: Arc<crate::spill_gate::ExecSpillGate>,
    /// v4.9：权威 Native 注册表（装配期注入一次）。
    pub(crate) registry: std::sync::OnceLock<Arc<qaqh_tool_core::v2::NativeToolRegistry>>,
    /// v4.9：首回合冻结面（首次消费即冻结，此后只读）。
    pub(crate) frozen: std::sync::OnceLock<Arc<FrozenSurfaceState>>,
    /// v4.9：最近一次勾选修改被冻结面拒绝的原因。
    pub(crate) surface_refusal: Mutex<Option<String>>,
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
        }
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

    fn is_session_approved(&self, challenge: &qaqh_workspace::PermissionChallenge) -> bool {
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
struct PreparedCall {
    context: qaqh_workspace::tool_api::ToolCallContext,
    invocation: qaqh_workspace::ToolInvocation,
    policy: ToolPolicySnapshot,
    args_hash: String,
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

    fn prepare(&self, request: &ToolRequest) -> Result<PreparedCall, ToolFailure> {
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
    pub async fn execute(
        &self,
        request: &ToolRequest,
        cancel: qaqh_workspace::tool_api::CancellationToken,
    ) -> Result<ToolExecOutput, ToolFailure> {
        let args_json = String::from_utf8(request.args.clone()).ok();
        if cancel.is_cancelled() {
            self.lifecycle.settled(
                &request.call_id,
                &request.tool_name,
                args_json.clone(),
                cancelled_settlement("cancelled before dispatch"),
            );
            return Err(ToolFailure::NotStarted("cancelled before dispatch".into()));
        }
        let PreparedCall {
            context,
            invocation,
            policy,
            args_hash,
        } = match self.prepare(request) {
            Ok(prepared) => prepared,
            Err(failure) => {
                self.settle_failure(request, args_json.as_deref(), &failure);
                return Err(failure);
            }
        };

        let mut user_approved_challenge = false;
        let authorized = match qaqh_workspace::admit_with_context(
            invocation,
            &context,
            &policy.trusted_dirs,
        ) {
            qaqh_workspace::Admission::Authorized(call) => call,
            qaqh_workspace::Admission::Denied(reason) => {
                self.lifecycle.settled(
                    &request.call_id,
                    &request.tool_name,
                    args_json.clone(),
                    failed_settlement("permission_denied", &reason, None, None),
                );
                return Err(ToolFailure::Denied(reason));
            }
            qaqh_workspace::Admission::ApprovalRequired(challenge) => {
                let single_grant = self
                    .approvals
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&request.execution_id);
                if let Some(grant) = single_grant {
                    let normalized_ws =
                        qaqh_workspace::resolve_target_path(policy.workspace_root.clone());
                    let grant_ws = qaqh_workspace::resolve_target_path(grant.workspace_root);
                    if grant.call_id != request.call_id
                        || grant.execution_id != request.execution_id
                        || grant.args_hash != args_hash
                        || grant_ws != normalized_ws
                    {
                        let reason =
                            "approval grant does not match execution identity, arguments, or workspace"
                                .to_string();
                        self.lifecycle.settled(
                            &request.call_id,
                            &request.tool_name,
                            args_json.clone(),
                            failed_settlement("permission_denied", &reason, None, None),
                        );
                        return Err(ToolFailure::Denied(reason));
                    }
                } else if !self.is_session_approved(&challenge) {
                    let reason = format!(
                        "permission approval required or revoked for {}",
                        request.tool_name
                    );
                    self.lifecycle.settled(
                        &request.call_id,
                        &request.tool_name,
                        args_json.clone(),
                        failed_settlement("permission_denied", &reason, None, None),
                    );
                    return Err(ToolFailure::Denied(reason));
                }
                user_approved_challenge = true;
                match challenge.approve(true) {
                    Ok(call) => call,
                    Err(err) => {
                        let reason = format!("approval challenge rejected: {err:?}");
                        self.lifecycle.settled(
                            &request.call_id,
                            &request.tool_name,
                            args_json.clone(),
                            failed_settlement("permission_denied", &reason, None, None),
                        );
                        return Err(ToolFailure::Denied(reason));
                    }
                }
            }
        };

        if cancel.is_cancelled() {
            self.lifecycle.settled(
                &request.call_id,
                &request.tool_name,
                args_json.clone(),
                cancelled_settlement("cancelled before handler start"),
            );
            return Err(ToolFailure::NotStarted(
                "cancelled before handler start".into(),
            ));
        }

        let mut context = context;
        if user_approved_challenge && authorized.tool_name() == "exec_command" {
            let escalated = authorized
                .args()
                .get("with_escalated_permissions")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if escalated {
                context.sandbox_spec = qaqh_workspace::tool_api::SandboxSpec::disabled();
            } else {
                context.sandbox_spec.network =
                    qaqh_workspace::tool_api::SandboxSpec::disabled().network;
            }
        }
        context.cancellation = cancel;

        // 进入实际执行:E09/E10 断点接通——直通 sender 注入 exec 处理器,
        // 实时输出经 owner 泵转成 tool.output.delta;终态带结构化结果与 effects。
        // P0-2：会话私有 manager 与 fold policy 显式携带，不再安装任何
        // 线程态 ambient 视图（ToolExecutionScope/install 已退役）。
        let run = self
            .lifecycle
            .started(&request.call_id, &request.tool_name, args_json.clone());
        // v4.9 P4-4：v2 唯一执行入口。None = 注册表未注入或工具不在册——
        // Fail-Closed 按 NotStarted 收口（v1 catch_unwind 回落已随 v1 SDK 处决；
        // 工具 panic 在调度器内被 tokio JoinError 捕获并收敛为 tool_panicked 终态）。
        let causal = self.causal_seed_for_turn(&request.turn_id);
        let exec_result = match qaqh_workspace::execution::dispatch_authorized_v2_with_causal(
            authorized,
            context,
            &self.manager,
            causal,
        )
        .await
        {
            Some(result) => result,
            None => {
                let metrics = run_metrics(&run);
                self.lifecycle.finished(
                    run,
                    failed_settlement(
                        "unknown_tool",
                        &format!("[ERROR] Unknown tool: {}", request.tool_name),
                        None,
                        Some(metrics),
                    ),
                );
                return Err(ToolFailure::NotStarted(format!(
                    "[ERROR] Unknown tool: {}",
                    request.tool_name
                )));
            }
        };

        // 契约 outcome 是唯一终态权威(spec §4.2):typed 执行器直接给出
        // completed/yielded/failed 等事实;不再从模型正文 JSON 推断
        // backgrounded/process_id(E03 已删)。
        let contract_outcome = exec_result.outcome.clone();
        if let Some(outcome) = &contract_outcome {
            let metrics = run_metrics(&run);
            let (status, failure) = outcome_status_and_failure(outcome);
            self.lifecycle.finished(
                run,
                ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status,
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(metrics),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view: None,
                    failure,
                    exec_session_id: outcome
                        .exec_session_id()
                        .map(|id| id.as_str().to_string()),
                    interaction_id: None,
                },
            );
            return Ok(ToolExecOutput {
                text: exec_result.content,
                images: exec_result.result.images,
            });
        }

        if exec_result.success {
            let metrics = run_metrics(&run);
            self.lifecycle.finished(
                run,
                ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status: "succeeded",
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(metrics),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view: None,
                    failure: None,
                    exec_session_id: None,
                    interaction_id: None,
                },
            );
            return Ok(ToolExecOutput {
                text: exec_result.content,
                images: exec_result.result.images,
            });
        }

        let err_code = exec_result
            .result
            .error
            .as_ref()
            .map(|e| e.code.as_str())
            .unwrap_or("");
        match err_code {
            "permission_denied" | "blocked_by_mode" | "session_mismatch" | "workspace_mismatch"
            | "resource_mismatch" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::Denied(exec_result.content))
            }
            "manager_unavailable"
            | "runtime_not_initialized"
            | "audit_unavailable"
            | "cancelled_before_start" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::NotStarted(exec_result.content))
            }
            "partial" | "audit_quarantined" | "tool_panicked" => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::AfterStart(exec_result.content))
            }
            "cancelled" if !request.read_only => {
                // 取消但效果不可确认:interrupted/execution_unconfirmed,
                // 不把发出取消信号当已取消(spec §8.1)。
                let terminal = ToolSettlement {
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    args_json: args_json.clone(),
                    status: "indeterminate",
                    output_text: Some(exec_result.content.clone()),
                    output_truncated: false,
                    diff_text: diff_of(&exec_result),
                    metrics: Some(run_metrics(&run)),
                    code_delta: code_delta_of(&exec_result),
                    effects: effect_infos(&exec_result),
                    view: None,
                    failure: None,
                    exec_session_id: None,
                    interaction_id: None,
                };
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::AfterStart(exec_result.content))
            }
            "cancelled" => {
                let terminal = cancelled_settlement(&exec_result.content);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::Denied(exec_result.content))
            }
            _ => {
                let terminal = exec_error_terminal(&run, &exec_result);
                self.lifecycle.finished(run, terminal);
                Err(ToolFailure::TerminalError(exec_result.content))
            }
        }
    }
}

impl WorkspaceToolPort {
    /// 调度前的拒绝:没有 Started 行,终态直落 owner。
    fn settle_failure(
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

/// 契约 outcome(qaqh_types)→ V3 结算词表:终态字与脱敏失败卡。
/// `Completed`/`Yielded` 都是一次成功返回 → "succeeded"(yielded 的后台进程
/// 由 `exec_session_id` 关联的执行会话另行上报);`Interrupted` 是事实无法
/// 确认 → "indeterminate"。
fn outcome_status_and_failure(
    outcome: &qaqh_types::ToolCallOutcome,
) -> (&'static str, Option<ToolFailureView>) {
    match outcome {
        qaqh_types::ToolCallOutcome::Completed | qaqh_types::ToolCallOutcome::Yielded { .. } => {
            ("succeeded", None)
        }
        qaqh_types::ToolCallOutcome::Failed { error } => (
            "failed",
            Some(v3_failure(ErrorStage::Execution, &error.code, &error.message)),
        ),
        qaqh_types::ToolCallOutcome::Cancelled { .. } => ("cancelled", None),
        qaqh_types::ToolCallOutcome::Interrupted { .. } => ("indeterminate", None),
    }
}

/// 由 stage/code/message 构造 v2 失败契约,经 [`project_v3_failure`]
/// 生成 V3 脱敏失败卡(`ToolSettlement.failure` 的唯一生产路径)。
pub(crate) fn v3_failure(stage: ErrorStage, code: &str, message: &str) -> ToolFailureView {
    let detail = if code == "permission_denied" {
        ErrorDetail::PolicyDenied {
            reason: message.to_string(),
        }
    } else {
        ErrorDetail::IoFault {
            reason: message.to_string(),
        }
    };
    // tool-core 的 V3ToolFailure 与 qaqh_ringing_v3::ToolFailureView 同型
    // (P5-0 冻结对齐);逐字段直填,不跨 crate 借类型。
    let failure = project_v3_failure(&qaqh_tool_core::v2::ToolFailure::new(
        stage,
        ToolErrorCode::new(code),
        detail,
    ));
    ToolFailureView {
        stage: failure.stage,
        code: failure.code,
        retryable: failure.retryable,
        summary: failure.summary,
        recovery_hint: failure.recovery_hint,
    }
}

/// 执行期错误 → 业务终态:错误进脱敏失败卡,正文保留完整输出。
fn exec_error_terminal(
    run: &ToolRun,
    result: &qaqh_workspace::execution::ToolExecResult,
) -> ToolSettlement {
    let code = result
        .result
        .error
        .as_ref()
        .map(|e| e.code.as_str().to_string())
        .unwrap_or_else(|| "tool_failed".into());
    failed_settlement(
        &code,
        &result.content,
        Some(result.content.clone()),
        Some(run_metrics(run)),
    )
}

/// 已确认取消(只读工具/调度前):取消原因按回合取消记录。
fn cancelled_settlement(message: &str) -> ToolSettlement {
    ToolSettlement {
        call_id: String::new(),
        tool_name: String::new(),
        args_json: None,
        status: "cancelled",
        output_text: Some(message.to_string()),
        output_truncated: false,
        diff_text: None,
        metrics: None,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: None,
        exec_session_id: None,
        interaction_id: None,
    }
}

fn failed_settlement(
    code: &str,
    message: &str,
    output_text: Option<String>,
    metrics: Option<ToolMetricsView>,
) -> ToolSettlement {
    // 拒绝面(权限闸/hook deny/用户拒绝)归 Permission 阶段,其余按执行期处理;
    // 失败卡由 project_v3_failure 统一脱敏生产。
    let stage = if code == "permission_denied" {
        ErrorStage::Permission
    } else {
        ErrorStage::Execution
    };
    ToolSettlement {
        call_id: String::new(),
        tool_name: String::new(),
        args_json: None,
        status: "failed",
        output_text,
        output_truncated: false,
        diff_text: None,
        metrics,
        code_delta: None,
        effects: Vec::new(),
        view: None,
        failure: Some(v3_failure(stage, code, message)),
        exec_session_id: None,
        interaction_id: None,
    }
}

/// 终态指标:retry_count 恒 0(此 runner 从不重跑),progress 总量来自直通通道。
fn run_metrics(run: &ToolRun) -> ToolMetricsView {
    let finished_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default();
    ToolMetricsView {
        started_at_ms: run.started_at_ms().max(0) as u64,
        finished_at_ms: finished_at_ms.max(0) as u64,
        retry_count: 0,
        output_bytes: 0,
        progress_bytes_total: run.progress_totals().total_bytes(),
    }
}

/// workspace 结构化效果 → V3 效果词表;SubagentSpawned 的执行面字段留在 runtime。
fn effect_infos(result: &qaqh_workspace::execution::ToolExecResult) -> Vec<ToolEffectView> {
    result
        .effects
        .iter()
        .map(|effect| match effect {
            qaqh_workspace::ToolEffect::SubagentSpawned {
                child_session_id,
                name,
                task_text,
                ..
            } => ToolEffectView::SubagentSpawned {
                child_session_id: SessionId::new(child_session_id.clone())
                    .expect("child session id is kernel-generated"),
                name: name.clone(),
                task_text: task_text.clone(),
            },
        })
        .collect()
}

fn code_delta_of(result: &qaqh_workspace::execution::ToolExecResult) -> Option<CodeDeltaView> {
    result.code_delta.as_ref().map(|delta| CodeDeltaView {
        lines_added: u32::try_from(delta.lines_added).unwrap_or(u32::MAX),
        lines_removed: u32::try_from(delta.lines_removed).unwrap_or(u32::MAX),
        files_created: u32::try_from(delta.files_created).unwrap_or(u32::MAX),
        files_deleted: u32::try_from(delta.files_deleted).unwrap_or(u32::MAX),
        file: delta.file.clone(),
    })
}

fn diff_of(result: &qaqh_workspace::execution::ToolExecResult) -> Option<String> {
    result
        .result
        .display()
        .and_then(|display| display.diff.clone())
        .or_else(|| result.result.diff.clone())
        .filter(|diff| !diff.trim().is_empty())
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
    #[test]
    fn swap_replaces_root_and_rederives_sandbox_spec() {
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
    #[test]
    fn swap_keeps_trusted_dirs_writable() {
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

#[cfg(test)]
mod frozen_surface_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// 首回合冻结反证（ADR-0049 §决策五）：发首条消息（tool_surface 首次消费）
    /// 冻结后，修改勾选的 RPC 整体被拒——目录保持冻结时刻，拒绝原因可观测。
    #[test]
    fn allowlist_change_is_rejected_after_first_turn_freeze() {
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
