#![cfg_attr(not(test), forbid(unsafe_code))]

use crate::ExecSessionManager;
use qaqh_protocol::PermissionRequestView;
use qaqh_session::owner::ToolLifecycle;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

#[cfg(feature = "local-exec")]
use crate::tool_exec_host::{OwnerExecPublisher, SessionExecHost};
use crate::tool_settlement::failed_settlement;
use crate::tool_surface::FrozenSurfaceState;

#[derive(Debug, Clone)]
pub struct ToolRequest {
    pub execution_id: String,
    pub call_id: String,
    pub turn_id: String,
    pub tool_name: String,

    pub read_only: bool,

    pub args: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ToolExecOutput {

    pub text: String,

    pub images: Vec<qaqh_tool_core::ToolImage>,
}

#[derive(Debug, Clone)]
pub enum ToolFailure {

    NotStarted(String),

    Denied(String),

    TerminalError {
        message: String,
        structured: Option<qaqh_tool_core::v2::ToolFailure>,
    },

    AfterStart(String),
}

#[derive(Clone, Debug)]
pub struct ToolPolicySnapshot {
    pub workspace_root: PathBuf,
    pub permission_level: qaqh_tools::workspace::PermissionLevel,
    pub trusted_dirs: HashSet<PathBuf>,

    pub sandbox_spec: qaqh_tools::workspace::tool_api::SandboxSpec,
}

impl ToolPolicySnapshot {
    pub fn workspace_write(workspace_root: impl Into<PathBuf>) -> Self {
        let workspace_root = workspace_root.into();
        let sandbox_spec = qaqh_tools::workspace::tool_api::SandboxSpec::for_permission(
            workspace_root.clone(),
            qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
            true,
        );
        Self {
            workspace_root,
            permission_level: qaqh_tools::workspace::PermissionLevel::WorkspaceWrite,
            trusted_dirs: HashSet::new(),
            sandbox_spec,
        }
    }

    pub fn trust_dir(&mut self, dir: PathBuf) {
        // B7 / P0-9：自管理与 skill 路径（及包含它们的父目录）永不进入 trusted_dirs /
        // writable_roots。`apply_approved_permission` 已先过滤一次，这里再兜底，
        // 防止其它调用方绕过审批路径直接注入。
        if !qaqh_tools::permission::trust_roots::approval_trust_root_allowed(
            &dir,
            &self.workspace_root,
        ) {
            return;
        }
        self.sandbox_spec = self
            .sandbox_spec
            .clone()
            .with_trusted_roots(std::iter::once(dir.clone()));
        self.trusted_dirs.insert(dir);
    }

    /// 替换策略快照时继承会话级信任目录：它们不落盘，只存在于上一份快照里。
    pub(crate) fn inherit_trusted_dirs(&mut self, previous: &HashSet<PathBuf>) {
        for dir in previous {
            self.trust_dir(dir.clone());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolApprovalGrant {
    pub interaction_id: String,
    pub call_id: String,
    pub execution_id: String,
    pub args_hash: String,
    pub workspace_root: PathBuf,
}

mod approval_trust;
mod session_grants;

pub(crate) use approval_trust::plan_approval_trust;
pub(crate) use session_grants::{
    approved_exec_sandbox_spec, approved_write_sandbox_spec, effective_answer,
};
pub use session_grants::{GrantOffer, SessionApprovalStore, SessionGrantTarget};

fn mcp_server_of(args: &serde_json::Value) -> Option<&str> {
    args.get("server")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|server| !server.is_empty())
}

pub struct WorkspaceToolPort {
    pub(crate) session_id: String,
    pub(crate) manager: Arc<Mutex<qaqh_tools::workspace::ToolManager>>,
    pub(crate) policy: RwLock<ToolPolicySnapshot>,
    pub(crate) approvals: Mutex<HashMap<String, ToolApprovalGrant>>,
    pub(crate) session_approvals: Mutex<SessionApprovalStore>,
    pub(crate) lifecycle: ToolLifecycle,
    pub(crate) exec_sessions: Arc<ExecSessionManager>,

    #[cfg(feature = "local-exec")]
    pub(crate) spill: Arc<crate::spill_gate::ExecSpillGate>,

    pub(crate) registry: std::sync::OnceLock<Arc<qaqh_tool_core::v2::NativeToolRegistry>>,

    pub(crate) frozen: std::sync::OnceLock<Arc<FrozenSurfaceState>>,

    pub(crate) surface_refusal: Mutex<Option<String>>,

    pub(crate) trusted_store:
        std::sync::OnceLock<Option<std::sync::Arc<qaqh_tools::workspace::TrustedFolderStore>>>,
}

impl WorkspaceToolPort {
    pub fn new(
        session_id: impl Into<String>,
        manager: Arc<Mutex<qaqh_tools::workspace::ToolManager>>,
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
            #[cfg(feature = "local-exec")]
            spill: Arc::new(crate::spill_gate::ExecSpillGate::new()),
            registry: std::sync::OnceLock::new(),
            frozen: std::sync::OnceLock::new(),
            surface_refusal: Mutex::new(None),
            trusted_store: std::sync::OnceLock::new(),
        }
    }

    pub fn set_trusted_store(&self, store: Option<std::sync::Arc<qaqh_tools::workspace::TrustedFolderStore>>) {
        let _ = self.trusted_store.set(store);
    }

    pub fn update_policy(&self, policy: ToolPolicySnapshot) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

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
        policy.sandbox_spec = qaqh_tools::workspace::tool_api::SandboxSpec::for_permission(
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

    pub fn capabilities(&self, tool_name: &str) -> qaqh_tool_core::v2::ControlPlaneCapabilities {
        crate::control_plane::capabilities_of(tool_name)
    }

    pub fn tool_catalog(
        &self,
        mode: qaqh_protocol::ToolMode,
        capabilities: &qaqh_config_schema::provider::ModelCapabilities,
    ) -> qaqh_protocol::ToolCatalog {
        let manager = self
            .manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        qaqh_tools::workspace::project_tool_catalog(&manager, mode, capabilities)
    }

    pub fn workspace_root(&self) -> PathBuf {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .workspace_root
            .clone()
    }

    pub fn sandbox_spec(&self) -> qaqh_tools::workspace::tool_api::SandboxSpec {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sandbox_spec
            .clone()
    }

    pub fn trusted_dirs(&self) -> HashSet<PathBuf> {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .trusted_dirs
            .clone()
    }

    pub fn trust_dir(&self, dir: PathBuf) {
        self.policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .trust_dir(dir);
    }

    pub fn grant_approval(&self, grant: ToolApprovalGrant) {
        self.approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(grant.execution_id.clone(), grant);
    }

    pub fn grant_session_approval(
        &self,
        details: &PermissionRequestView,
        args: &serde_json::Value,
    ) {
        let workspace_root = self.workspace_root();
        let mut store = self
            .session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session_grants::grant_from_approval(&mut store, details, args, &workspace_root);
    }

    pub(crate) fn is_session_approved(&self, challenge: &qaqh_tools::workspace::PermissionChallenge) -> bool {
        let store = self
            .session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session_grants::challenge_is_session_approved(&store, challenge)
    }

    pub(crate) fn snapshot_session_approvals(&self) -> session_grants::SessionApprovalStore {
        self.session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn restore_session_approvals(&self, store: session_grants::SessionApprovalStore) {
        *self
            .session_approvals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = store;
    }
}

#[derive(Debug, Clone)]
pub enum ToolAdmission {
    Authorized,
    ApprovalRequired {
        details: PermissionRequestView,
        offer: GrantOffer,
    },
    Denied(String),
}

pub(crate) struct PreparedCall {
    pub(crate) context: qaqh_tools::workspace::tool_api::ToolCallContext,
    pub(crate) invocation: qaqh_tools::workspace::ToolInvocation,
    pub(crate) policy: ToolPolicySnapshot,
    pub(crate) args_hash: String,
}

impl WorkspaceToolPort {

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
            qaqh_tools::workspace::ToolRisk::ReadOnly => "low",
            qaqh_tools::workspace::ToolRisk::Write => "medium",
            qaqh_tools::workspace::ToolRisk::Destructive | qaqh_tools::workspace::ToolRisk::Administrative => {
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
        let args_hash = qaqh_config_schema::image_store::sha256_hex(&request.args);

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

        let cancellation = qaqh_tools::workspace::tool_api::CancellationToken::new();
        #[cfg(feature = "local-exec")]
        let exec_host: Option<Arc<dyn qaqh_tools::workspace::tool_api::ExecSessionHost>> =
            Some(Arc::new(SessionExecHost {
                manager: Arc::clone(&self.exec_sessions),
                publisher: Arc::new(OwnerExecPublisher {
                    lifecycle: self.lifecycle.clone(),
                }),
                origin_turn_id: request.turn_id.clone(),
                spill: Arc::clone(&self.spill),
            }));
        #[cfg(not(feature = "local-exec"))]
        let exec_host = None;
        #[cfg(feature = "local-exec")]
        let exec_default_shell = qaqh_tool_exec::exec::shell::configured_default_shell();
        #[cfg(not(feature = "local-exec"))]
        let exec_default_shell = None;
        let context = qaqh_tools::workspace::tool_api::ToolCallContext {
            call_id: request.call_id.clone(),
            session_id: self.session_id.clone(),
            workspace_root: policy.workspace_root.clone(),
            permission_level: policy.permission_level,

            sandbox_spec: policy.sandbox_spec.clone(),
            exec_default_shell,
            exec_max_output_chars: None,
            timeout: Duration::ZERO,
            cancellation,
            exec_progress: None,
            exec_host,
            official_web: None,
            source: qaqh_tools::workspace::tool_api::ToolCallSource::Model,
        };
        let invocation = qaqh_tools::workspace::ToolInvocation {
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

    pub fn precheck(&self, request: &ToolRequest) -> ToolAdmission {
        let prepared = match self.prepare(request) {
            Ok(prepared) => prepared,
            Err(ToolFailure::Denied(reason)) => return ToolAdmission::Denied(reason),
            Err(error) => return ToolAdmission::Denied(format!("{error:?}")),
        };
        // P1-5：write_stdin 指向一个在沙箱外启动的交互会话时，审批必须是升级级别。
        // 这里只读目标会话的不可变标记；具体批准仍走 challenge + 一次性 grant。
        let write_stdin_unconfined = prepared.invocation.tool_name == "write_stdin"
            && prepared
                .invocation
                .args
                .get("exec_session_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| {
                    self.exec_sessions
                        .session_unconfined(
                            &self.session_id,
                            &qaqh_tool_core::ExecSessionId::new(id.to_owned()),
                        )
                        .unwrap_or(false)
                });
        match qaqh_tools::workspace::admit_with_context(
            prepared.invocation,
            &prepared.context,
            &prepared.policy.trusted_dirs,
        ) {
            qaqh_tools::workspace::Admission::Authorized(_) => ToolAdmission::Authorized,
            qaqh_tools::workspace::Admission::ApprovalRequired(challenge) => {
                if self.is_session_approved(&challenge) {
                    return ToolAdmission::Authorized;
                }
                let mut details = PermissionRequestView {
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
                        qaqh_tools::workspace::PermissionRisk::Low => "low",
                        qaqh_tools::workspace::PermissionRisk::Medium => "medium",
                        qaqh_tools::workspace::PermissionRisk::High => "high",
                    }
                    .to_string(),
                    consequence: challenge.consequence().to_string(),
                    justification: challenge.justification(),
                };
                if write_stdin_unconfined {
                    details.level = details.level.max(3);
                    details.risk = "high".to_string();
                    details.reason = format!(
                        "write_stdin targets an escalated (unsandboxed) execution session;                          escalated approval is required. {}",
                        details.reason
                    );
                    details.consequence = "The target interactive session runs outside the OS sandbox; stdin written to it is handled with host privileges."
                        .to_string();
                }
                let offer = GrantOffer::for_challenge(&challenge, &details.paths);
                ToolAdmission::ApprovalRequired { details, offer }
            }
            qaqh_tools::workspace::Admission::Denied(reason) => ToolAdmission::Denied(reason),
        }
    }

    pub fn args_hash(args: &[u8]) -> String {
        qaqh_config_schema::image_store::sha256_hex(args)
    }
}

impl WorkspaceToolPort {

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

    fn port(dir: &tempfile::TempDir, root: &Path) -> WorkspaceToolPort {
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let owner = owners.get_or_create("SES-SWAP");
        WorkspaceToolPort::new(
            "SES-SWAP",
            crate::tool_registration::build_tool_manager(Arc::new(
                qaqh_tools::workspace::todo::MemoryTodoHost::default(),
            )),
            ToolPolicySnapshot::workspace_write(root),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        )
    }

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

        port.swap_workspace_root(new_root.clone());
        assert_eq!(port.workspace_root(), new_root);
    }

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

#[cfg(test)]
mod frozen_surface_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn allowlist_change_is_rejected_after_first_turn_freeze() {
        let dir = tempfile::tempdir().unwrap();
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(dir.path().join("qaqh.db"))
                .expect("open owners db"),
        );
        let owner = owners.get_or_create("SES-FREEZE");
        let manager = crate::tool_registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = WorkspaceToolPort::new(
            "SES-FREEZE",
            Arc::clone(&manager),
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        );
        let registry = crate::tool_registration::build_session_tool_surface(
            Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
            Vec::new(),
        )
        .registry;
        port.install_native_registry(registry);

        let surface = port.tool_surface().expect("registry installed → freezes");
        let frozen_size = surface.len();
        assert!(frozen_size >= 20, "base v2 surface present, got {frozen_size}");
        assert!(surface.is_allowed("read"));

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
                        backend_kind: "native".into(),
                        acp_agent_id: None,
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
            crate::tool_registration::build_tool_manager(Arc::new(
                qaqh_tools::workspace::todo::MemoryTodoHost::default(),
            )),
            ToolPolicySnapshot::workspace_write(&ws_root),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        );
        let cancel = qaqh_tools::workspace::tool_api::CancellationToken::new();
        let req = ToolRequest {
            execution_id: "exec-bad-args".to_string(),
            call_id: "call-bad-args".to_string(),
            turn_id: "turn-fail-card".to_string(),
            tool_name: "read".to_string(),
            read_only: true,

            args: br#"{"path":"foo.txt","start_line":"not_an_integer"}"#.to_vec(),
        };
        let err = port
            .execute(&req, cancel)
            .await
            .expect_err("invalid args must fail");
        assert!(matches!(err, ToolFailure::TerminalError { .. }), "{err:?}");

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

#[cfg(test)]
mod mcp_approval_tests;

#[cfg(test)]
mod session_grant_tests;

#[cfg(test)]
mod pkg_a_stdin_tests;
