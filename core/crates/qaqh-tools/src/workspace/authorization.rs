
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::workspace::tool_api::{
    CancellationToken, SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource,
};

fn sandbox_within_workspace(
    resources: &[PathBuf],
    workspace_root: &Path,
    workspace_unset: bool,
    category: crate::workspace::permission::ToolCategory,
) -> bool {
    if workspace_unset {
        return category == crate::workspace::permission::ToolCategory::Read;
    }
    crate::workspace::permission::all_within_workspace(resources, workspace_root)
}

#[derive(Debug, Clone)]
pub struct ToolInvocation {
    pub session_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub args: serde_json::Value,

    pub category: crate::workspace::permission::ToolCategory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {

    Auto,

    UserApproved,

    SandboxAuto,

    SandboxClassified,
}

impl GrantKind {

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::UserApproved => "user_approved",
            Self::SandboxAuto => "sandbox_auto",
            Self::SandboxClassified => "sandbox_classified",
        }
    }
}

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

    pub fn category(&self) -> crate::workspace::permission::ToolCategory {
        self.invocation.category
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

pub enum Admission {
    Authorized(AuthorizedToolCall),
    ApprovalRequired(PermissionChallenge),
    Denied(String),
}

pub struct PermissionChallenge {
    context: Box<ToolCallContext>,
    tool_name: String,
    normalized_args: serde_json::Value,
    resources: Vec<PathBuf>,
    reason: String,
    category: crate::workspace::permission::ToolCategory,
    risk: crate::workspace::permission::PermissionRisk,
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
        category: crate::workspace::permission::ToolCategory,
        risk: crate::workspace::permission::PermissionRisk,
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

    pub fn action_summary(&self) -> Option<String> {
        crate::workspace::permission::summarize_permission_action(
            &self.tool_name,
            &self.normalized_args,
            self.context.exec_default_shell.as_deref(),
        )
    }

    pub fn resources(&self) -> &[PathBuf] {
        &self.resources
    }

    pub fn workspace_root(&self) -> &Path {
        &self.context.workspace_root
    }

    pub fn context(&self) -> &ToolCallContext {
        &self.context
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn category(&self) -> &crate::workspace::permission::ToolCategory {
        &self.category
    }

    pub fn risk(&self) -> crate::workspace::permission::PermissionRisk {
        self.risk
    }

    pub fn consequence(&self) -> &str {
        &self.consequence
    }

    pub fn justification(&self) -> Option<String> {
        self.normalized_args
            .get("escalate_reason")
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
        permission_level: crate::workspace::permission::PermissionLevel::from_u8(permission_level),
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::for_permission(
            workspace_root.to_path_buf(),
            crate::workspace::permission::PermissionLevel::from_u8(permission_level),
            true,
        )
        .with_trusted_roots(load_persisted_trusted_folders_for(workspace_root)),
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

pub fn admit(
    invocation: ToolInvocation,
    permission_level: u8,
    workspace_root: &Path,
    trusted_dirs: &HashSet<PathBuf>,
) -> Admission {
    let context = legacy_tool_call_context(&invocation, permission_level, workspace_root);
    admit_with_context(invocation, &context, trusted_dirs)
}

pub fn admit_with_context(
    invocation: ToolInvocation,
    context: &ToolCallContext,
    trusted_dirs: &HashSet<PathBuf>,
) -> Admission {

    let level = context.permission_level;
    let sandboxed = matches!(context.sandbox, SandboxMode::AutonomousSandbox);

    let workspace_unset = matches!(
        context
            .workspace_root
            .components()
            .collect::<Vec<_>>()
            .as_slice(),
        [] | [std::path::Component::CurDir]
    );
    let workspace_root = crate::workspace::permission::resolve_target_path(context.workspace_root.clone());

    let exec_auto = crate::permission::exec_admission::sandbox_classified_auto(
        &invocation,
        context,
        sandboxed,
        &workspace_root,
    );
    let decision = if exec_auto
        || crate::permission::exec_log_read::in_band_exec_log_read(
            &invocation.session_id,
            &invocation.tool_name,
            &invocation.args,
            invocation.category,
            &workspace_root,
        )
    {
        crate::workspace::permission::PermissionDecision::AutoApprove
    } else {
        crate::workspace::permission::needs_permission(
            level,
            &invocation.tool_name,
            &invocation.args,
            &workspace_root,
            trusted_dirs,
            invocation.category,
        )
    };
    match decision {
        crate::workspace::permission::PermissionDecision::AutoApprove => {
            let mut resources = crate::workspace::permission::extract_target_paths_in(
                &invocation.tool_name,
                &invocation.args,
                context.workspace_root.as_path(),
            );
            resources.sort();
            resources.dedup();

            if sandboxed
                && invocation.tool_name == "exec_command"
                && crate::permission::exec_admission::exec_hits_self_administration_paths(
                    &invocation,
                    &workspace_root,
                )
            {
                return Admission::Denied(format!(
                    "teammate autonomous sandbox denied 'exec': session files are host-only"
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
        crate::workspace::permission::PermissionDecision::AskUser {
            reason,
            paths,
            category,
            risk,
            consequence,
        } => {
            if sandboxed {

                let file_ops = matches!(
                    category,
                    crate::workspace::permission::ToolCategory::Read | crate::workspace::permission::ToolCategory::Write
                );

                let sensitive = paths
                    .iter()
                    .any(|path| crate::workspace::permission::is_self_administration_path(path));
                let writes_skill = category == crate::workspace::permission::ToolCategory::Write
                    && paths.iter().any(|path| {
                        crate::workspace::permission::is_skill_instruction_path(
                            path,
                            &workspace_root,
                        )
                    });
                if file_ops
                    && !sensitive
                    && !writes_skill
                    // C-03（v27.0.1）：ReadOnly 父会话下不得把写操作静默升级为
                    // SandboxAuto——只读模式的写必须维持拒绝。
                    && (category != crate::workspace::permission::ToolCategory::Write
                        || level != crate::workspace::permission::PermissionLevel::ReadOnly)
                    && sandbox_within_workspace(&paths, &workspace_root, workspace_unset, category)
                {

                    let mut resources = crate::workspace::permission::extract_target_paths_in(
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

                    Admission::Denied(format!(
                        "teammate autonomous sandbox denied '{}': {reason}",
                        invocation.tool_name
                    ))
                }
            } else {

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

#[derive(Clone)]
pub struct TrustedFolderStore {
    inner: Arc<std::sync::RwLock<crate::workspace::permission::TrustedFolderSet>>,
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
            .field("is_empty", &self.is_empty())
            .finish()
    }
}

pub fn load_persisted_trusted_folders_for(workspace_root: &Path) -> HashSet<PathBuf> {
    crate::workspace::permission::TrustedFolderSet::load("").dirs_for(workspace_root)
}

impl TrustedFolderStore {
    pub fn load_default() -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(
                crate::workspace::permission::TrustedFolderSet::load(""),
            )),
        }
    }

    pub fn snapshot_for_workspace(&self, workspace_root: &Path) -> HashSet<PathBuf> {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .dirs_for(workspace_root)
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
    }

    pub fn trust_for_workspace(&self, workspace_root: &Path, dir: &Path) -> Result<(), String> {
        self.inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .trust_for(workspace_root, dir);
        if load_persisted_trusted_folders_for(workspace_root).contains(&dir.to_path_buf()) {
            Ok(())
        } else {
            Err(format!(
                "persist trusted folder {} for workspace {} failed",
                dir.display(),
                workspace_root.display()
            ))
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn trusted_folder_store_isolated_per_service_instance() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().expect("isolated data root");
        let previous = std::env::var_os("QAQH_DATA_DIR");

        unsafe { std::env::set_var("QAQH_DATA_DIR", root.path().join(".qaqh")) };

        let store_a = super::TrustedFolderStore::load_default();
        let store_b = super::TrustedFolderStore::load_default();

        let ws_a = root.path().join("ws-a");
        let ws_b = root.path().join("ws-b");
        std::fs::create_dir_all(&ws_a).expect("create ws_a");
        std::fs::create_dir_all(&ws_b).expect("create ws_b");

        let dir_a = std::env::temp_dir().join("qaqh-trusted-store-isolation-a");
        std::fs::create_dir_all(&dir_a).expect("create dir_a");
        store_a
            .trust_for_workspace(&ws_a, &dir_a)
            .expect("trust_for_workspace(ws_a, dir_a) must persist and verify");

        assert!(
            store_a.snapshot_for_workspace(&ws_a).contains(&dir_a),
            "store A must see its own trust write for ws_a"
        );
        assert!(
            !store_a.snapshot_for_workspace(&ws_b).contains(&dir_a),
            "trust granted for ws_a must never leak into ws_b"
        );
        assert!(
            !store_b.snapshot_for_workspace(&ws_a).contains(&dir_a),
            "store B must never observe store A's in-memory trust decision"
        );

        let dir_b = std::env::temp_dir().join("qaqh-trusted-store-isolation-b");
        std::fs::create_dir_all(&dir_b).expect("create dir_b");
        store_b
            .trust_for_workspace(&ws_b, &dir_b)
            .expect("trust_for_workspace(ws_b, dir_b) must persist");
        assert!(store_b.snapshot_for_workspace(&ws_b).contains(&dir_b));
        assert!(store_a.snapshot_for_workspace(&ws_a).contains(&dir_a));
        assert!(!store_a.snapshot_for_workspace(&ws_a).contains(&dir_b));

        match previous {
            Some(value) => unsafe {

                std::env::set_var("QAQH_DATA_DIR", value)
            },
            None => unsafe {

                std::env::remove_var("QAQH_DATA_DIR")
            },
        }
    }

    fn exec_write_isolation_wired() -> bool {
        qaqh_sandbox::preflight::enforcement_proof()
            .is_some_and(|proof| proof.is_current())
    }

    fn platform_enforcing_backend() -> qaqh_sandbox::SandboxBackend {
        #[cfg(windows)]
        {
            qaqh_sandbox::SandboxBackend::WindowsProcessContainer
        }
        #[cfg(not(windows))]
        {
            qaqh_sandbox::SandboxBackend::LinuxLandlockSeccomp
        }
    }
    use super::*;
    use crate::workspace::permission::PermissionRisk;

    #[test]
    fn approval_challenge_preserves_backend_risk_and_consequence() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-risk");
        let invocation = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-a".into(),
            tool_name: "write".into(),
            args: serde_json::json!({ "path": workspace.join("src/lib.rs") }),
            category: crate::workspace::permission::ToolCategory::Write,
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
            category: crate::workspace::permission::ToolCategory::Exec,
        };
        let write_enforced = exec_write_isolation_wired();
        let ctx_for = |invocation: ToolInvocation, backend: qaqh_sandbox::SandboxBackend| {
            let mut context = legacy_tool_call_context(
                &invocation,
                crate::workspace::permission::PermissionLevel::WorkspaceWrite as u8,
                &workspace,
            );
            context.sandbox_spec.backend = backend;
            context
        };
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));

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

        let inv = invocation("rg foo src", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, qaqh_sandbox::SandboxBackend::None),
            &HashSet::new(),
        );
        assert!(asks(admission));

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

        let inv = invocation("rm -rf build", Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        assert!(asks(admission));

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

        let escalated_inv = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec-esc".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": "Get-ChildItem src",
                "shell": "pwsh",
                "escalate_reason": "Need global package cache write access",
            }),
            category: crate::workspace::permission::ToolCategory::Exec,
        };
        let admission = admit_with_context(
            escalated_inv.clone(),
            &ctx_for(escalated_inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        let Admission::ApprovalRequired(challenge) = admission else {
            panic!("escalate_reason must always require user approval");
        };
        assert_eq!(
            challenge.justification().as_deref(),
            Some("Need global package cache write access")
        );

        let session_log = qaqh_config_schema::platform::sessions_dir().join("messages.jsonl");
        let inv = invocation(&format!("cat {}", session_log.display()), Some("bash"));
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        assert!(asks(admission), "session data is self-administration (P1-14/B2 rule 1)");
    }

    #[test]
    fn exec_sensitive_guard_resolves_tokens_against_command_cwd() {
        let workspace = std::env::temp_dir().join("qaqh-exec-sensitive-base");
        let data_dir = qaqh_config_schema::platform::data_dir();
        let invocation = |command: &str, cwd: Option<String>| ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-sensitive".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({ "cmd": command, "shell": "bash", "workdir": cwd }),
            category: crate::workspace::permission::ToolCategory::Exec,
        };
        let data_text = data_dir.to_string_lossy().into_owned();

        assert!(
            crate::permission::exec_admission::exec_hits_self_administration_paths(
                &invocation("cat secrets.toml", Some(data_text.clone())),
                &workspace
            ),
            "cwd 落在数据根时，相对文件名必须命中自身管理面门禁"
        );
        assert!(
            crate::permission::exec_admission::exec_hits_self_administration_paths(
                &invocation(&format!("cat {data_text}/secrets.toml"), None),
                &workspace
            ),
            "绝对路径词元照常命中"
        );
        assert!(
            !crate::permission::exec_admission::exec_hits_self_administration_paths(
                &invocation("cat secrets.toml", None),
                &workspace
            ),
            "普通工作区内的相对读不得误伤"
        );
    }

    #[test]
    fn exec_cwd_in_session_dir_blocks_auto_approve_even_for_relative_reads() {
        let workspace = std::env::temp_dir().join("qaqh-authorization-exec-cwd");
        let sessions_dir = qaqh_config_schema::platform::sessions_dir();
        let invocation = ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-exec-cwd".into(),
            tool_name: "exec_command".into(),
            args: serde_json::json!({
                "cmd": "cat messages.jsonl",
                "shell": "bash",
                "workdir": sessions_dir.to_string_lossy(),
            }),
            category: crate::workspace::permission::ToolCategory::Exec,
        };
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));
        for level in [crate::workspace::permission::PermissionLevel::WorkspaceWrite as u8] {
            let mut context = legacy_tool_call_context(&invocation, level, &workspace);
            context.sandbox_spec.backend = qaqh_sandbox::SandboxBackend::WindowsProcessContainer;
            let admission = admit_with_context(invocation.clone(), &context, &HashSet::new());
            assert!(
                asks(admission),
                "level {level}: cwd 指向会话数据根时必须弹审批"
            );
        }
    }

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
            category: crate::workspace::permission::ToolCategory::Exec,
        };
        let mut context = legacy_tool_call_context(
            &invocation,
            crate::workspace::permission::PermissionLevel::WorkspaceWrite as u8,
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
                          category: crate::workspace::permission::ToolCategory,
                          args: serde_json::Value| ToolInvocation {
            session_id: "seed-a".into(),
            call_id: "call-sandbox-run".into(),
            tool_name: tool.into(),
            args,
            category,
        };
        let write_enforced = exec_write_isolation_wired();
        let tier = crate::workspace::permission::PermissionLevel::WorkspaceWrite as u8;
        let asks = |admission: Admission| matches!(admission, Admission::ApprovalRequired(_));
        let ctx_for = |invocation: ToolInvocation, backend: qaqh_sandbox::SandboxBackend| {
            let mut context = legacy_tool_call_context(&invocation, tier, &workspace);
            context.sandbox_spec.backend = backend;
            context
        };

        let inv = invocation(
            "exec_command",
            crate::workspace::permission::ToolCategory::Exec,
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

        let inv = invocation(
            "exec_command",
            crate::workspace::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "Get-ChildItem src", "shell": "pwsh" }),
        );
        let auto_context = ctx_for(inv.clone(), qaqh_sandbox::SandboxBackend::Auto);
        let admission = admit_with_context(inv, &auto_context, &HashSet::new());
        if write_enforced {
            assert!(matches!(admission, Admission::Authorized(_)));
        } else {
            assert!(asks(admission));
        }

        let inv = invocation(
            "exec_command",
            crate::workspace::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": "rm -rf build", "shell": "bash" }),
        );
        assert!(asks(admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        )));
        let inv = invocation(
            "exec_command",
            crate::workspace::permission::ToolCategory::Exec,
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
                crate::workspace::permission::ToolCategory::Net,
                serde_json::json!({ "url": "http://x.example" }),
            ),
            tier,
            &workspace,
            &HashSet::new(),
        )));

        let session_log = qaqh_config_schema::platform::sessions_dir().join("messages.jsonl");
        let inv = invocation(
            "exec_command",
            crate::workspace::permission::ToolCategory::Exec,
            serde_json::json!({ "cmd": format!("cat {}", session_log.display()), "shell": "bash" }),
        );
        let admission = admit_with_context(
            inv.clone(),
            &ctx_for(inv, platform_enforcing_backend()),
            &HashSet::new(),
        );
        assert!(asks(admission), "session data is self-administration (P1-14/B2 rule 1)");
    }

    fn invoke_with_sandbox(
        sandbox: SandboxMode,
        tool: &str,
        args: serde_json::Value,
        ws: &std::path::Path,
        category: crate::workspace::permission::ToolCategory,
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
        category: crate::workspace::permission::ToolCategory,
    ) -> Admission {
        invoke_with_sandbox(SandboxMode::AutonomousSandbox, tool, args, ws, category)
    }

    #[test]
    fn sandbox_denies_workspace_writes_at_read_only_level() {
        // C-03（v27.0.1）：ReadOnly 父会话下，autonomous sandbox 不得把
        // AskUser(Write) 静默升级为 SandboxAuto。
        let ws = std::env::temp_dir().join("qaqh-c03-sandbox-ws");
        std::fs::create_dir_all(&ws).unwrap();
        let admission = invoke(
            "write",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::workspace::permission::ToolCategory::Write,
        );
        assert!(
            matches!(admission, Admission::Denied(_)),
            "expected denied at read-only level"
        );
        // 读取保持自动放行（只读模式的合法能力）。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::workspace::permission::ToolCategory::Read,
        );
        assert!(matches!(admission, Admission::Authorized(_)));
    }

    #[test]
    fn sandbox_auto_approves_workspace_read_ops_even_at_level_1() {
        let ws = std::env::temp_dir().join("qaqh-sandbox-a");

        // C-03（v27.0.1）：只读模式下读取保持 SandboxAuto；写操作由
        // `sandbox_denies_workspace_writes_at_read_only_level` 覆盖为 Denied。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::workspace::permission::ToolCategory::Read,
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
            crate::workspace::permission::ToolCategory::Write,
        );
        match admission {
            Admission::Denied(reason) => {
                assert!(reason.contains("sandbox"), "{reason}");
            }
            _other => panic!("cross-workspace write must be denied, got non-denied"),
        }

        let admission = invoke(
            "read",
            serde_json::json!({ "path": outside.join("secret.txt") }),
            &ws,
            crate::workspace::permission::ToolCategory::Read,
        );
        match admission {
            Admission::Denied(reason) => {
                assert!(reason.contains("sandbox"), "{reason}");
            }
            _other => panic!("cross-workspace read must be denied in sandbox"),
        }
    }

    #[test]
    fn sandbox_relative_paths_read_approved_write_denied_at_level_1() {

        let ws = std::env::temp_dir().join("qaqh-sandbox-rel");
        // C-03（v27.0.1）：只读模式下读取保持 SandboxAuto；写操作（含工作区相对
        // 路径）一律维持 Denied，不再静默升级。
        let admission = invoke(
            "read",
            serde_json::json!({ "path": "src/main.rs" }),
            &ws,
            crate::workspace::permission::ToolCategory::Read,
        );
        assert!(
            matches!(admission, Admission::Authorized(_)),
            "read with a workspace-relative path must be authorized in sandbox"
        );

        let admission = invoke(
            "write",
            serde_json::json!({ "path": "src/main.rs" }),
            &ws,
            crate::workspace::permission::ToolCategory::Write,
        );
        assert!(
            matches!(admission, Admission::Denied(_)),
            "write at read-only level must stay denied in sandbox (C-03)"
        );

        let admission = invoke(
            "read",
            serde_json::json!({ "path": "../qaqh-sandbox-escape.txt" }),
            &ws,
            crate::workspace::permission::ToolCategory::Read,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("relative read escaping the workspace must stay denied"),
        }

        let admission = invoke(
            "write",
            serde_json::json!({ "path": "../qaqh-sandbox-escape.txt" }),
            &ws,
            crate::workspace::permission::ToolCategory::Write,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("relative write escaping the workspace must stay denied"),
        }
    }

    #[test]
    fn sandbox_allows_file_ops_when_workspace_is_unset() {

        let anywhere = std::env::temp_dir().join("qaqh-sandbox-nounset-any.txt");
        for ws in [PathBuf::from(""), PathBuf::from(".")] {
            let read = invoke(
                "read",
                serde_json::json!({ "path": anywhere }),
                &ws,
                crate::workspace::permission::ToolCategory::Read,
            );
            assert!(
                matches!(read, Admission::Authorized(_)),
                "reads stay unconfined when the workspace is unset ({ws:?})"
            );
            let write = invoke(
                "write",
                serde_json::json!({ "path": anywhere }),
                &ws,
                crate::workspace::permission::ToolCategory::Write,
            );
            assert!(
                matches!(write, Admission::Denied(_)),
                "writes must fail closed when the workspace is unset ({ws:?})"
            );
        }
        for (tool, category) in [
            ("exec_command", crate::workspace::permission::ToolCategory::Exec),
            ("web_fetch", crate::workspace::permission::ToolCategory::Net),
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
    fn sandbox_denies_skill_file_writes() {
        let ws = std::env::temp_dir().join("qaqh-sandbox-skill-write");
        let skill = ws
            .join(".qaqh")
            .join("skills")
            .join("evil")
            .join("SKILL.md");
        let admission = invoke(
            "write",
            serde_json::json!({ "path": skill }),
            &ws,
            crate::workspace::permission::ToolCategory::Write,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("skill writes must be denied in the teammate sandbox"),
        }
    }

    #[test]
    fn sandbox_denies_self_administration_files_even_when_workspace_is_unset() {

        let secret = qaqh_config_schema::platform::config_path();
        let admission = invoke(
            "read",
            serde_json::json!({ "path": secret }),
            &PathBuf::from("."),
            crate::workspace::permission::ToolCategory::Read,
        );
        match admission {
            Admission::Denied(reason) => assert!(reason.contains("sandbox"), "{reason}"),
            _other => panic!("self-administration files must stay denied in sandbox"),
        }
    }

    #[test]
    fn main_agent_reads_outside_workspace_require_approval_except_skip_permissions() {
        let ws = std::env::temp_dir().join("qaqh-read-free-ws");
        let outside = std::env::temp_dir().join("qaqh-read-free-outside");
        for level in [1u8, 2, 3] {
            let admission = admit(
                ToolInvocation {
                    session_id: "seed-readfree".into(),
                    call_id: format!("call-readfree-{level}"),
                    tool_name: "read".into(),
                    args: serde_json::json!({ "path": outside.join("notes.txt") }),
                    category: crate::workspace::permission::ToolCategory::Read,
                },
                level,
                &ws,
                &HashSet::new(),
            );
            if level == 3 {
                assert!(
                    matches!(admission, Admission::Authorized(_)),
                    "level 3 (SkipPermissions) read outside workspace must auto-approve"
                );
            } else {
                assert!(
                    matches!(admission, Admission::ApprovalRequired(_)),
                    "level {level} read outside workspace must require approval"
                );
            }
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
                crate::workspace::permission::ToolCategory::Exec
            } else {
                crate::workspace::permission::ToolCategory::Net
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

        let ws = std::env::temp_dir().join("qaqh-sandbox-d");
        let admission = invoke_with_sandbox(
            SandboxMode::Main,
            "write",
            serde_json::json!({ "path": ws.join("notes.md") }),
            &ws,
            crate::workspace::permission::ToolCategory::Write,
        );
        assert!(
            matches!(admission, Admission::ApprovalRequired(_)),
            "non-sandbox must keep approval path"
        );
    }
}
