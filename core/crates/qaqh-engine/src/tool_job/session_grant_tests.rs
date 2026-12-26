//! A-5 / B7 / ADR-0074 反证测试：会话授权最小化、不得隐式开网、审批信任根过滤。
//!
//! 红证阶段（基线 9d1133df）只使用当时已存在的公开/ crate 内 API：
//! `SessionApprovalStore::grant`、`WorkspaceToolPort::grant_session_approval` /
//! `is_session_approved` / `execute` / `precheck`、`SessionLoop::apply_approved_permission`。
//! 每条 A-5 期望都在基线上产生**断言失败**而不是编译失败。

#![allow(clippy::unwrap_used)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_config_schema::policy::NetworkPolicy;
use qaqh_protocol::{PermissionGrantScope, PermissionRequestView};
use qaqh_tools::workspace::permission::ToolCategory;
use qaqh_tools::workspace::tool_api::{
    CancellationToken, SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource,
};
use qaqh_tools::workspace::{
    Admission, PermissionChallenge, PermissionLevel, PermissionRisk, ToolInvocation,
    TrustedFolderStore, admit_with_context, path_within_dir, resolve_target_path,
};

use crate::ports::PermissionAnswer as EnginePermissionAnswer;
use crate::tool_job::{
    GrantOffer, SessionApprovalStore, SessionGrantTarget, ToolAdmission, ToolApprovalGrant,
    ToolPolicySnapshot, ToolRequest, WorkspaceToolPort,
};

const SESSION_ID: &str = "SES-SESSION-GRANT";

/// `push_data_root` 是进程全局开关：本模块内所有改写 data root 的测试串行执行。
static DATA_ROOT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn tool_invocation(tool_name: &str, category: ToolCategory, args: serde_json::Value) -> ToolInvocation {
    ToolInvocation {
        session_id: SESSION_ID.to_string(),
        call_id: format!("call-{tool_name}"),
        tool_name: tool_name.to_string(),
        args,
        category,
    }
}

fn context(workspace_root: &Path) -> ToolCallContext {
    ToolCallContext {
        call_id: "call-session-grant".to_string(),
        session_id: SESSION_ID.to_string(),
        workspace_root: workspace_root.to_path_buf(),
        permission_level: PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::for_permission(
            workspace_root.to_path_buf(),
            PermissionLevel::WorkspaceWrite,
            true,
        ),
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

fn challenge(
    workspace_root: &Path,
    invocation: ToolInvocation,
    trusted: &HashSet<PathBuf>,
) -> PermissionChallenge {
    match admit_with_context(invocation, &context(workspace_root), trusted) {
        Admission::ApprovalRequired(challenge) => challenge,
        Admission::Authorized(_) => panic!("expected an approval challenge, got Authorized"),
        Admission::Denied(reason) => panic!("expected an approval challenge, got Denied: {reason}"),
    }
}

fn details_of(challenge: &PermissionChallenge) -> PermissionRequestView {
    PermissionRequestView {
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
            PermissionRisk::Low => "low",
            PermissionRisk::Medium => "medium",
            PermissionRisk::High => "high",
        }
        .to_string(),
        consequence: challenge.consequence().to_string(),
        justification: challenge.justification(),
    }
}

fn exec_args(cmd: &str, escalated: bool) -> serde_json::Value {
    if escalated {
        serde_json::json!({
            "cmd": cmd,
            "shell": "bash",
            "escalate_reason": "session grant probe",
        })
    } else {
        serde_json::json!({
            "cmd": cmd,
            "shell": "bash",
        })
    }
}

fn exec_args_on_shell(cmd: &str, escalated: bool, shell: &str) -> serde_json::Value {
    if escalated {
        serde_json::json!({
            "cmd": cmd,
            "shell": shell,
            "escalate_reason": "session grant probe",
        })
    } else {
        serde_json::json!({
            "cmd": cmd,
            "shell": shell,
        })
    }
}

fn exec_challenge(
    workspace_root: &Path,
    args: &serde_json::Value,
    trusted: &HashSet<PathBuf>,
) -> PermissionChallenge {
    challenge(
        workspace_root,
        tool_invocation("exec_command", ToolCategory::Exec, args.clone()),
        trusted,
    )
}

fn write_args(target: &Path) -> serde_json::Value {
    serde_json::json!({ "path": target.display().to_string(), "content": "probe" })
}

fn write_challenge(
    workspace_root: &Path,
    target: &Path,
    trusted: &HashSet<PathBuf>,
) -> PermissionChallenge {
    challenge(
        workspace_root,
        tool_invocation("write", ToolCategory::Write, write_args(target)),
        trusted,
    )
}

fn port_for(base: &Path, workspace_root: &Path) -> WorkspaceToolPort {
    let owners = Arc::new(
        qaqh_session::owner::OwnerDirectory::open(base.join("qaqh.db")).expect("open owners db"),
    );
    let owner = owners.get_or_create(SESSION_ID);
    WorkspaceToolPort::new(
        SESSION_ID,
        qaqh_tools::workspace::registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        )),
        ToolPolicySnapshot::workspace_write(workspace_root.to_path_buf()),
        owner.lifecycle(),
        Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
    )
}

fn write_details(paths: &[String], reason: &str) -> PermissionRequestView {
    PermissionRequestView {
        tool_name: "write".to_string(),
        action_summary: None,
        reason: reason.to_string(),
        paths: paths.to_vec(),
        category: "write".to_string(),
        level: 2,
        risk: "high".to_string(),
        consequence: "probe".to_string(),
        justification: None,
    }
}

// ---------------------------------------------------------------------------
// A-5 ① / ②：exec 会话授权只收窄到前缀，提权维度独立
// ---------------------------------------------------------------------------

#[tokio::test]
async fn escalated_grant_for_one_prefix_does_not_approve_another_prefix_or_non_escalated() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let first_args = exec_args("cargo test --lib", true);
    let first = exec_challenge(&ws, &first_args, &trusted);
    let details = details_of(&first);
    assert_eq!(details.category, "exec");
    port.grant_session_approval(&details, &first_args);

    let other_prefix = exec_args("cargo build", true);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &other_prefix, &trusted)),
        "A-5: a different escalated prefix must still require approval"
    );

    let same_prefix_sandboxed = exec_args("cargo test --lib --quiet", false);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &same_prefix_sandboxed, &trusted)),
        "an escalated approval must not spill into the non-escalated dimension"
    );
}

#[tokio::test]
async fn exec_prefix_grant_matches_only_same_prefix_plain_extensions_and_same_shell() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let first_args = exec_args("cargo test --lib", false);
    let first = exec_challenge(&ws, &first_args, &trusted);
    port.grant_session_approval(&details_of(&first), &first_args);

    let exact = exec_args("cargo test --lib", false);
    assert!(
        port.is_session_approved(&exec_challenge(&ws, &exact, &trusted)),
        "the exact approved command may be re-run under the session grant"
    );
    let plain_extension = exec_args("cargo test --lib --quiet", false);
    assert!(
        port.is_session_approved(&exec_challenge(&ws, &plain_extension, &trusted)),
        "a plain trailing argument on the same prefix stays inside the prefix grant"
    );

    let different_prefix = exec_args("cargo build", false);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &different_prefix, &trusted)),
        "A-5: another prefix must still require approval"
    );

    for smuggled in [
        "cargo test --lib --quiet; echo pwn",
        "cargo test --lib --quiet && echo pwn",
        "cargo test --lib --quiet $(echo x)",
        "cargo test --lib --quiet > out.txt",
        "cargo test --lib \"--quiet\"",
        "cargo test --lib --quiet %USERPROFILE%",
    ] {
        let args = exec_args(smuggled, false);
        assert!(
            !port.is_session_approved(&exec_challenge(&ws, &args, &trusted)),
            "shell metacharacters must not ride on the plain prefix: {smuggled}"
        );
    }

    let other_shell = exec_args_on_shell("cargo test --lib", false, "pwsh");
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &other_shell, &trusted)),
        "the same text under another shell dialect is not the granted command"
    );
}

#[tokio::test]
async fn sensitive_or_high_risk_commands_never_ride_on_an_exec_prefix_grant() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let safe_args = exec_args("rg foo", false);
    let safe = exec_challenge(&ws, &safe_args, &trusted);
    port.grant_session_approval(&details_of(&safe), &safe_args);
    let harmless = exec_args("rg foo src", false);
    assert!(
        port.is_session_approved(&exec_challenge(&ws, &harmless, &trusted)),
        "harmless same-prefix command is covered"
    );
    let sensitive = exec_args("rg foo .env", false);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &sensitive, &trusted)),
        "A1 sensitive-path hit must require a fresh approval even under a matching prefix"
    );

    let risky_args = exec_args("rm -rf build", false);
    let risky = exec_challenge(&ws, &risky_args, &trusted);
    port.grant_session_approval(&details_of(&risky), &risky_args);
    let risky_extension = exec_args("rm -rf build extra", false);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &risky_extension, &trusted)),
        "A1 high-risk (recursive delete) hit must require a fresh approval"
    );
}

// ---------------------------------------------------------------------------
// A-5 ②：write 会话授权只覆盖被批准的具体路径
// ---------------------------------------------------------------------------

#[tokio::test]
async fn write_session_grant_covers_only_the_approved_concrete_path() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let shared = dir.path().join("outside-a");
    let unrelated = dir.path().join("outside-b");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&unrelated).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let target = shared.join("notes.md");
    let approved = write_challenge(&ws, &target, &trusted);
    assert_eq!(*approved.category(), ToolCategory::Write);
    port.grant_session_approval(&details_of(&approved), &write_args(&target));

    let same = write_challenge(&ws, &target, &trusted);
    assert!(
        port.is_session_approved(&same),
        "the exact approved concrete path may be written again"
    );
    let elsewhere = write_challenge(&ws, &unrelated.join("secret.txt"), &trusted);
    assert!(
        !port.is_session_approved(&elsewhere),
        "A-5: writing another unrelated external directory must still require approval"
    );
    let sibling = write_challenge(&ws, &shared.join("other.md"), &trusted);
    assert!(
        !port.is_session_approved(&sibling),
        "a write grant is one concrete path, not a whole-directory subtree"
    );
}

// ---------------------------------------------------------------------------
// A-5 ③：Net 只能 Once；会话授权对 Net 恒为 false
// ---------------------------------------------------------------------------

#[tokio::test]
async fn net_is_never_session_approved() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let args = serde_json::json!({ "url": "https://example.com/data.json" });
    let fetch = challenge(
        &ws,
        tool_invocation("web_fetch", ToolCategory::Net, args.clone()),
        &trusted,
    );
    assert_eq!(*fetch.category(), ToolCategory::Net);
    let details = details_of(&fetch);
    assert_eq!(details.category, "net");
    port.grant_session_approval(&details, &args);

    let next = challenge(
        &ws,
        tool_invocation("web_fetch", ToolCategory::Net, args.clone()),
        &trusted,
    );
    assert!(
        !port.is_session_approved(&next),
        "B7: without an explicit network option, Net must stay Once-only (fail-closed)"
    );
}

// ---------------------------------------------------------------------------
// ADR-0089：审批卡供给的范围 = 授权引擎兑现的范围
// ---------------------------------------------------------------------------

/// 按钮供给了「本对话」⇔ 同一条挑战在批准后确实被会话授权替代。
fn assert_offer_matches_enforcement(challenge: &PermissionChallenge) -> GrantOffer {
    let details = details_of(challenge);
    let offer = GrantOffer::for_challenge(challenge, &details.paths);
    let mut store = SessionApprovalStore::default();
    super::session_grants::grant_from_approval(
        &mut store,
        &details,
        challenge.normalized_args(),
        challenge.workspace_root(),
    );
    assert_eq!(
        super::session_grants::challenge_is_session_approved(&store, challenge),
        offer.session.is_some(),
        "offered scope must equal what a later identical challenge rides on: {}",
        challenge.reason()
    );
    offer
}

#[test]
fn offered_scope_is_exactly_what_a_session_grant_can_replace() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let trusted = HashSet::new();

    let plain = exec_challenge(&ws, &exec_args("cargo test --lib", false), &trusted);
    assert_eq!(
        assert_offer_matches_enforcement(&plain).session,
        Some(SessionGrantTarget::ExecCommand)
    );

    // 线上实测：这些卡片上点「本对话默认允许 / 始终允许」从不生效，硬门只许逐次审批。
    for gated in [
        "git push origin main",
        "bash -ic 'git fetch --all --prune'",
        "pwsh -NoProfile -Command Get-ChildItem",
        "rm -rf build",
        "printenv",
    ] {
        let gated_challenge = exec_challenge(&ws, &exec_args(gated, false), &trusted);
        assert_eq!(
            assert_offer_matches_enforcement(&gated_challenge),
            GrantOffer::default(),
            "`{gated}` hits a hard gate and must stay once-only"
        );
    }

    let outside_file = outside.join("notes.md");
    let folder_offer =
        assert_offer_matches_enforcement(&write_challenge(&ws, &outside_file, &trusted));
    assert_eq!(folder_offer.session, Some(SessionGrantTarget::WritePaths));
    assert_eq!(
        folder_offer.trusted_dirs,
        vec![resolve_target_path(outside.clone())]
    );
    assert!(folder_offer.is_persistent());

    let control_offer = assert_offer_matches_enforcement(&write_challenge(
        &ws,
        &ws.join(".git").join("config"),
        &trusted,
    ));
    assert_eq!(control_offer.session, Some(SessionGrantTarget::WritePaths));
    assert!(
        control_offer.trusted_dirs.is_empty() && !control_offer.is_persistent(),
        "inside-workspace paths are exact-path grants: nothing is persisted"
    );

    let fetch = challenge(
        &ws,
        tool_invocation(
            "web_fetch",
            ToolCategory::Net,
            serde_json::json!({ "url": "https://example.com/data.json" }),
        ),
        &trusted,
    );
    assert_eq!(
        assert_offer_matches_enforcement(&fetch),
        GrantOffer::default()
    );

    let read = challenge(
        &ws,
        tool_invocation(
            "read",
            ToolCategory::Read,
            serde_json::json!({ "path": outside_file.display().to_string() }),
        ),
        &trusted,
    );
    assert_eq!(
        assert_offer_matches_enforcement(&read),
        GrantOffer::default()
    );

    let mcp = challenge(
        &ws,
        tool_invocation(
            "mcp_call",
            ToolCategory::Exec,
            serde_json::json!({ "server": "docs", "tool": "search", "args": {} }),
        ),
        &trusted,
    );
    assert_eq!(
        assert_offer_matches_enforcement(&mcp).session,
        Some(SessionGrantTarget::McpServer)
    );
}

// ---------------------------------------------------------------------------
// 既有 MCP 按 server 会话授权不得回归
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mcp_call_session_approval_remains_scoped_to_one_server() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let port = port_for(dir.path(), &ws);
    let trusted = HashSet::new();

    let mcp_args = |server: &str| {
        serde_json::json!({ "server": server, "tool": "search", "args": {} })
    };
    let docs = challenge(
        &ws,
        tool_invocation("mcp_call", ToolCategory::Exec, mcp_args("docs")),
        &trusted,
    );
    port.grant_session_approval(&details_of(&docs), &mcp_args("docs"));
    assert!(
        port.is_session_approved(&challenge(
            &ws,
            tool_invocation("mcp_call", ToolCategory::Exec, mcp_args("docs")),
            &trusted
        )),
        "approved MCP server stays session-approved"
    );
    assert!(
        !port.is_session_approved(&challenge(
            &ws,
            tool_invocation("mcp_call", ToolCategory::Exec, mcp_args("ops")),
            &trusted
        )),
        "other MCP servers still need their own approval"
    );
    let exec = exec_args("ls", false);
    assert!(
        !port.is_session_approved(&exec_challenge(&ws, &exec, &trusted)),
        "an MCP server approval must not grant exec_command"
    );
}

// ---------------------------------------------------------------------------
// A-5 ④：审批 paths 指向自管理 / skill 路径时，不进 trust 集合、不持久化
// ---------------------------------------------------------------------------

struct ApprovalHarness {
    session_loop: Arc<crate::session_loop::SessionLoop>,
    port: Arc<WorkspaceToolPort>,
    store: Arc<TrustedFolderStore>,
    ws: PathBuf,
    _temp: tempfile::TempDir,
    _data_root: qaqh_config_schema::platform::DataRootOverride,
}

impl ApprovalHarness {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().to_path_buf();
        let data_root = base.join("data-root");
        std::fs::create_dir_all(data_root.join("workspace").join("sessions")).unwrap();
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let data_root_guard =
            qaqh_config_schema::platform::push_data_root(&data_root).expect("pin temp data root");
        let store = Arc::new(TrustedFolderStore::load_default());
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(base.join("owners.db"))
                .expect("open owners db"),
        );
        let owner = owners.get_or_create(SESSION_ID);
        let port = Arc::new(WorkspaceToolPort::new(
            SESSION_ID,
            qaqh_tools::workspace::registration::build_tool_manager(Arc::new(
                qaqh_tools::workspace::todo::MemoryTodoHost::default(),
            )),
            ToolPolicySnapshot::workspace_write(ws.clone()),
            owner.lifecycle(),
            Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
        ));
        port.set_trusted_store(Some(Arc::clone(&store)));
        let provider = qaqh_llm::ProviderConfig::chat(
            "http://127.0.0.1:1",
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        let spec = crate::provider_job::ProviderRequestSpec::new(provider, 1024);
        let session_loop =
            crate::session_loop::SessionLoop::new(SESSION_ID, owner, Arc::clone(&port), spec, ws.clone());
        Self {
            session_loop,
            port,
            store,
            ws,
            _temp: temp,
            _data_root: data_root_guard,
        }
    }

    fn data_root(&self) -> PathBuf {
        qaqh_config_schema::platform::data_dir()
    }

    fn persisted_store_file(&self) -> PathBuf {
        self.data_root()
            .join("workspace")
            .join("sessions")
            .join("trusted_folders.json")
    }

    fn policy(&self) -> ToolPolicySnapshot {
        self.port
            .policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    async fn approve(
        &self,
        details: &PermissionRequestView,
        args: &serde_json::Value,
        scope: PermissionGrantScope,
        trust_folder: bool,
    ) {
        let request = ToolRequest {
            execution_id: "exec-session-grant-approval".to_string(),
            call_id: "call-session-grant-approval".to_string(),
            turn_id: "turn-session-grant".to_string(),
            tool_name: details.tool_name.clone(),
            read_only: false,
            args: serde_json::to_vec(args).unwrap(),
        };
        let answer = EnginePermissionAnswer {
            approved: true,
            trust_folder,
            scope,
        };
        let interaction_id =
            qaqh_protocol::InteractionId::new("int-session-grant".to_string()).unwrap();
        self.session_loop
            .apply_approved_permission(
                details,
                args,
                &request,
                "call-session-grant-approval",
                answer,
                &interaction_id,
            )
            .await;
    }
}

#[tokio::test]
async fn session_approval_never_trusts_or_persists_self_managed_paths() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let h = ApprovalHarness::new().await;
    let data_root = h.data_root();
    let sessions = data_root.join("workspace").join("sessions").join("SES-PROBE");
    std::fs::create_dir_all(&sessions).unwrap();
    let secrets = data_root.join("secrets.toml");
    std::fs::write(&secrets, "token = 'probe'").unwrap();
    std::fs::write(data_root.join("qaqh.db"), b"probe").unwrap();
    let protected = vec![
        secrets.clone(),
        data_root.join("qaqh.db"),
        data_root.join("config.toml"),
        data_root.join("providers.toml"),
        sessions.clone(),
        sessions.join("messages.jsonl"),
    ];
    let paths: Vec<String> = protected
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let details = write_details(&paths, "Daemon self-configuration access requires confirmation");
    let input = serde_json::json!({ "path": paths[0], "content": "probe" });

    h.approve(&details, &input, PermissionGrantScope::Session, false)
        .await;

    let policy = h.policy();
    assert!(
        policy.trusted_dirs.is_empty(),
        "A-5: self-managed paths must never enter trusted_dirs: {:?}",
        policy.trusted_dirs
    );
    assert!(
        !policy
            .sandbox_spec
            .writable_roots
            .iter()
            .any(|root| path_within_dir(&data_root, root)),
        "A-5: self-managed paths must never enter writable_roots: {:?}",
        policy.sandbox_spec.writable_roots
    );
    assert!(
        h.store.snapshot_for_workspace(&h.ws).is_empty(),
        "Session scope must not persist trusted dirs: {:?}",
        h.store.snapshot_for_workspace(&h.ws)
    );
    assert!(!h.persisted_store_file().exists());
}

#[tokio::test]
async fn persistent_approval_never_trusts_or_persists_self_managed_paths() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let h = ApprovalHarness::new().await;
    let data_root = h.data_root();
    let sessions = data_root.join("workspace").join("sessions").join("SES-PROBE");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("messages.jsonl"), b"{}\n").unwrap();
    let protected = vec![
        data_root.join("qaqh.db"),
        data_root.join("secrets.toml"),
        sessions.clone(),
        sessions.join("messages.jsonl"),
    ];
    let paths: Vec<String> = protected
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let details = write_details(&paths, "Daemon self-configuration access requires confirmation");
    let input = serde_json::json!({ "path": paths[0], "content": "probe" });

    h.approve(&details, &input, PermissionGrantScope::Persistent, false)
        .await;

    let policy = h.policy();
    assert!(
        policy.trusted_dirs.is_empty(),
        "A-5: self-managed paths must never enter trusted_dirs: {:?}",
        policy.trusted_dirs
    );
    assert!(
        !policy
            .sandbox_spec
            .writable_roots
            .iter()
            .any(|root| path_within_dir(&data_root, root)),
        "A-5: self-managed paths must never enter writable_roots: {:?}",
        policy.sandbox_spec.writable_roots
    );
    assert!(
        h.store.snapshot_for_workspace(&h.ws).is_empty(),
        "A-5: self-managed paths must never be persisted: {:?}",
        h.store.snapshot_for_workspace(&h.ws)
    );
    assert!(
        !h.persisted_store_file().exists(),
        "A-5: trusted_store must not be written for self-managed paths: {}",
        h.persisted_store_file().display()
    );
}

#[tokio::test]
async fn direct_child_of_self_managed_parent_is_not_trusted_through_its_parent() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let h = ApprovalHarness::new().await;
    let data_root = h.data_root();
    let target = data_root.join("not-on-the-protected-list.txt");
    let details = write_details(&[target.to_string_lossy().into_owned()], "write outside workspace");
    let input = serde_json::json!({ "path": target.to_string_lossy(), "content": "probe" });

    h.approve(&details, &input, PermissionGrantScope::Session, false)
        .await;

    let policy = h.policy();
    assert!(
        policy.trusted_dirs.is_empty(),
        "a parent directory that contains protected subpaths must not be trusted: {:?}",
        policy.trusted_dirs
    );
    assert!(
        !policy
            .sandbox_spec
            .writable_roots
            .iter()
            .any(|root| path_within_dir(&data_root, root)),
        "a parent directory that contains protected subpaths must not become a writable root: {:?}",
        policy.sandbox_spec.writable_roots
    );
}

#[tokio::test]
async fn approval_paths_in_skill_directories_never_enter_trust_or_persist() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let home = qaqh_config_schema::platform::home_dir();
    let skill_file = home
        .join(".claude")
        .join("skills")
        .join("qaqh-session-grant-probe")
        .join("SKILL.md");
    let details = write_details(
        &[skill_file.to_string_lossy().into_owned()],
        "Writing a skill file requires confirmation: 'write'",
    );
    let input = serde_json::json!({ "path": skill_file.to_string_lossy(), "content": "probe" });

    {
        let h = ApprovalHarness::new().await;
        h.approve(&details, &input, PermissionGrantScope::Session, false)
            .await;
        let policy = h.policy();
        assert!(
            policy.trusted_dirs.is_empty(),
            "A-5: skill instruction paths must never enter trusted_dirs: {:?}",
            policy.trusted_dirs
        );
        let candidate = skill_file.parent().unwrap();
        assert!(
            !policy
                .sandbox_spec
                .writable_roots
                .iter()
                .any(|root| path_within_dir(candidate, root)),
            "A-5: skill instruction paths must never enter writable_roots: {:?}",
            policy.sandbox_spec.writable_roots
        );
        assert!(h.store.snapshot_for_workspace(&h.ws).is_empty());
    }

    {
        let h = ApprovalHarness::new().await;
        h.approve(&details, &input, PermissionGrantScope::Persistent, false)
            .await;
        let policy = h.policy();
        assert!(
            policy.trusted_dirs.is_empty(),
            "A-5: skill instruction paths must never enter trusted_dirs: {:?}",
            policy.trusted_dirs
        );
        assert!(
            h.store.snapshot_for_workspace(&h.ws).is_empty(),
            "A-5: skill instruction paths must never be persisted: {:?}",
            h.store.snapshot_for_workspace(&h.ws)
        );
        assert!(
            !h.persisted_store_file().exists(),
            "A-5: trusted_store must not be written for skill paths: {}",
            h.persisted_store_file().display()
        );
    }
    drop(_root_lock);
}

#[tokio::test]
async fn ordinary_external_path_keeps_folder_trust_and_persistent_store_semantics() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let h = ApprovalHarness::new().await;
    let outside = tempfile::tempdir().unwrap();
    let shared = outside.path().join("shared-notes");
    std::fs::create_dir_all(&shared).unwrap();
    let target = shared.join("notes.md");
    let paths = vec![target.to_string_lossy().into_owned()];
    let details = write_details(&paths, "write outside workspace");
    let input = serde_json::json!({ "path": paths[0], "content": "probe" });
    let expected = resolve_target_path(shared.clone());

    h.approve(&details, &input, PermissionGrantScope::Session, false)
        .await;
    let policy = h.policy();
    assert!(
        policy.trusted_dirs.contains(&expected),
        "ordinary external parent dir is still trusted for the session: {:?}",
        policy.trusted_dirs
    );
    assert!(
        policy.sandbox_spec.writable_roots.contains(&expected),
        "ordinary external parent dir is still a writable root: {:?}",
        policy.sandbox_spec.writable_roots
    );
    assert!(
        h.store.snapshot_for_workspace(&h.ws).is_empty(),
        "Session scope stays in memory only: {:?}",
        h.store.snapshot_for_workspace(&h.ws)
    );

    h.approve(&details, &input, PermissionGrantScope::Persistent, false)
        .await;
    assert!(
        h.store.snapshot_for_workspace(&h.ws).contains(&expected),
        "Persistent scope persists an ordinary trusted dir for this workspace: {:?}",
        h.store.snapshot_for_workspace(&h.ws)
    );
    let other_ws = outside.path().join("other-workspace");
    std::fs::create_dir_all(&other_ws).unwrap();
    assert!(
        !h.store.snapshot_for_workspace(&other_ws).contains(&expected),
        "Persistent scope must stay scoped to the approving workspace, never global"
    );
    assert!(h.persisted_store_file().exists());
}

#[tokio::test]
async fn session_write_approval_still_requires_approval_for_unrelated_external_dir() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let h = ApprovalHarness::new().await;
    let outside_a = tempfile::tempdir().unwrap();
    let shared = outside_a.path().join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let approved_file = shared.join("notes.md");
    let paths = vec![approved_file.to_string_lossy().into_owned()];
    let details = write_details(&paths, "write outside workspace");
    let input = serde_json::json!({ "path": paths[0], "content": "probe" });

    h.approve(&details, &input, PermissionGrantScope::Session, false)
        .await;
    let trusted = h.policy().trusted_dirs;

    let same_again = admit_with_context(
        tool_invocation("write", ToolCategory::Write, write_args(&approved_file)),
        &context(&h.ws),
        &trusted,
    );
    assert!(
        matches!(same_again, Admission::Authorized(_)),
        "ordinary folder trust still covers the approved folder"
    );

    let outside_b = tempfile::tempdir().unwrap();
    let unrelated_dir = outside_b.path().join("other");
    std::fs::create_dir_all(&unrelated_dir).unwrap();
    let unrelated = challenge(
        &h.ws,
        tool_invocation(
            "write",
            ToolCategory::Write,
            write_args(&unrelated_dir.join("secret.txt")),
        ),
        &trusted,
    );
    assert!(
        !h.port.is_session_approved(&unrelated),
        "A-5: another unrelated external directory must still require approval"
    );
}

// ---------------------------------------------------------------------------
// A-5 ③：批准非提权 exec 后，实际传给执行层的 sandbox_spec 必须仍为 network=Deny
// ---------------------------------------------------------------------------

struct RecordingExec {
    recorded: Arc<Mutex<Option<SandboxSpec>>>,
}

impl qaqh_tool_core::v2::AsyncTool for RecordingExec {
    type Args = serde_json::Value;

    fn spec(&self) -> qaqh_tool_core::v2::ToolSpec {
        use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
        qaqh_tool_core::v2::ToolSpec {
            name: ToolName::new("exec_command").expect("static tool name"),
            domain: qaqh_tool_core::v2::ToolDomain::Process,
            description: "records the sandbox_spec handed to an approved exec_command".to_string(),
            category: qaqh_tool_core::permission::ToolCategory::Exec,
            risk: qaqh_tool_core::ToolRisk::ReadOnly,
            capabilities: ToolCapabilities {
                concurrency: Concurrency::Parallel,
                streaming: false,
                cancel_grace: Duration::from_secs(1),
                idempotent: true,
                workspace_bound: false,
                interactive: false,
                image_output: false,
            },
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(10),
        }
    }

    fn resources(&self, _args: &Self::Args) -> qaqh_tool_core::v2::ResourceScope {
        qaqh_tool_core::v2::ResourceScope::None
    }

    fn run(
        &self,
        ctx: Arc<ToolCallContext>,
        _args: Self::Args,
    ) -> qaqh_tool_core::v2::BoxToolFuture {
        *self.recorded.lock().unwrap() = Some(ctx.sandbox_spec.clone());
        Box::pin(std::future::ready(Ok(
            qaqh_tool_core::v2::ToolArtifact::ControlAck {
                tool: "exec_command".to_string(),
                message: "recorded".to_string(),
            },
        )))
    }
}

fn recording_port(
    temp: &Path,
    workspace_root: &Path,
    owners: &Arc<qaqh_session::owner::OwnerDirectory>,
    recorded: Arc<Mutex<Option<SandboxSpec>>>,
) -> WorkspaceToolPort {
    let mut mgr = qaqh_tools::workspace::ToolManager::new();
    let registry = qaqh_tool_core::v2::NativeToolRegistry::build(vec![
        qaqh_tool_core::v2::ErasedAsyncTool::erase(RecordingExec { recorded }),
    ])
    .expect("recording registry builds");
    mgr.install_native_registry(registry);
    let _ = temp;
    WorkspaceToolPort::new(
        SESSION_ID,
        Arc::new(Mutex::new(mgr)),
        ToolPolicySnapshot::workspace_write(workspace_root.to_path_buf()),
        owners.get_or_create(SESSION_ID).lifecycle(),
        Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
    )
}

fn exec_request(execution_id: &str, call_id: &str, args: &serde_json::Value) -> ToolRequest {
    ToolRequest {
        execution_id: execution_id.to_string(),
        call_id: call_id.to_string(),
        turn_id: "turn-net-probe".to_string(),
        tool_name: "exec_command".to_string(),
        read_only: false,
        args: serde_json::to_vec(args).unwrap(),
    }
}

fn single_grant(port: &WorkspaceToolPort, request: &ToolRequest) {
    port.grant_approval(ToolApprovalGrant {
        interaction_id: "int-net-probe".to_string(),
        call_id: request.call_id.clone(),
        execution_id: request.execution_id.clone(),
        args_hash: WorkspaceToolPort::args_hash(&request.args),
        workspace_root: port.workspace_root(),
    });
}

async fn recording_fixture() -> (
    tempfile::TempDir,
    qaqh_config_schema::platform::DataRootOverride,
    Arc<qaqh_session::owner::OwnerDirectory>,
    WorkspaceToolPort,
    Arc<Mutex<Option<SandboxSpec>>>,
    PathBuf,
) {
    let temp = tempfile::tempdir().unwrap();
    let data_root = temp.path().join("data-root");
    std::fs::create_dir_all(&data_root).unwrap();
    let guard = qaqh_config_schema::platform::push_data_root(&data_root).expect("pin temp data root");
    let ws = temp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let owners = Arc::new(
        qaqh_session::owner::OwnerDirectory::open(temp.path().join("owners.db"))
            .expect("open owners db"),
    );
    let recorded = Arc::new(Mutex::new(None));
    let port = recording_port(temp.path(), &ws, &owners, Arc::clone(&recorded));
    (temp, guard, owners, port, recorded, ws)
}

#[tokio::test]
async fn once_approved_non_escalated_exec_keeps_network_deny_and_sandbox_enabled() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let (_temp, _guard, _owners, port, recorded, _ws) = recording_fixture().await;
    let args = exec_args("echo network-probe", false);
    let request = exec_request("exec-net-once-1", "call-net-once-1", &args);
    let details = match port.precheck(&request) {
        ToolAdmission::ApprovalRequired { details, .. } => details,
        _ => panic!("exec_command without a proof must require approval before any grant"),
    };
    assert_eq!(details.category, "exec");
    single_grant(&port, &request);

    let outcome = port.execute(&request, CancellationToken::new()).await;
    assert!(outcome.is_ok(), "approved exec should run: {:?}", outcome.err());
    let seen = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("the recording exec tool must have been dispatched");
    assert_eq!(
        seen.network,
        NetworkPolicy::Deny,
        "A-5: approving a non-escalated command must not open network for that call"
    );
    assert!(seen.enabled, "non-escalated approval still runs inside the sandbox spec");
    assert_eq!(port.sandbox_spec().network, NetworkPolicy::Deny);
}

#[tokio::test]
async fn session_approved_non_escalated_exec_keeps_network_deny() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let (_temp, _guard, _owners, port, recorded, _ws) = recording_fixture().await;
    let args = exec_args("echo network-probe", false);
    let probe = exec_request("exec-net-session-probe", "call-net-session-probe", &args);
    let details = match port.precheck(&probe) {
        ToolAdmission::ApprovalRequired { details, .. } => details,
        _ => panic!("exec_command without a proof must require approval before any grant"),
    };
    port.grant_session_approval(&details, &args);

    let request = exec_request("exec-net-session-1", "call-net-session-1", &args);
    let outcome = port.execute(&request, CancellationToken::new()).await;
    assert!(outcome.is_ok(), "session-approved exec should run: {:?}", outcome.err());
    let seen = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("the recording exec tool must have been dispatched");
    assert_eq!(
        seen.network,
        NetworkPolicy::Deny,
        "A-5: a session approval for a non-escalated command must not open network"
    );
    assert_eq!(port.sandbox_spec().network, NetworkPolicy::Deny);
}

#[tokio::test]
async fn escalated_once_approval_still_uses_disabled_sandbox_for_that_call_only() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let (_temp, _guard, _owners, port, recorded, _ws) = recording_fixture().await;
    let args = exec_args("echo escalated-probe", true);
    let request = exec_request("exec-esc-once-1", "call-esc-once-1", &args);
    single_grant(&port, &request);

    let outcome = port.execute(&request, CancellationToken::new()).await;
    assert!(outcome.is_ok(), "approved escalated exec should run: {:?}", outcome.err());
    let seen = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("the recording exec tool must have been dispatched");
    assert!(!seen.enabled, "escalated exec keeps the existing SandboxSpec::disabled() semantics");
    assert_eq!(seen.network, NetworkPolicy::Allow);
    let policy_spec = port.sandbox_spec();
    assert!(policy_spec.enabled, "the session policy itself is never rewritten");
    assert_eq!(policy_spec.network, NetworkPolicy::Deny);
}

#[tokio::test]
async fn escalated_session_approval_is_scoped_to_its_prefix_and_uses_disabled_spec_only_then() {
    let _root_lock = DATA_ROOT_LOCK.lock().await;
    let (_temp, _guard, _owners, port, recorded, _ws) = recording_fixture().await;
    let args = exec_args("echo escalated-probe", true);
    let probe = exec_request("exec-esc-session-probe", "call-esc-session-probe", &args);
    let details = match port.precheck(&probe) {
        ToolAdmission::ApprovalRequired { details, .. } => details,
        _ => panic!("escalated exec must require approval before any grant"),
    };
    port.grant_session_approval(&details, &args);

    let same = exec_request("exec-esc-session-1", "call-esc-session-1", &args);
    let outcome = port.execute(&same, CancellationToken::new()).await;
    assert!(outcome.is_ok(), "session-approved escalated exec should run: {:?}", outcome.err());
    let seen = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("the recording exec tool must have been dispatched");
    assert!(!seen.enabled, "same-prefix escalated session approval runs unsandboxed for that call");
    assert_eq!(seen.network, NetworkPolicy::Allow);
    assert_eq!(port.sandbox_spec().network, NetworkPolicy::Deny);

    *recorded.lock().unwrap() = None;
    let other_args = exec_args("echo other-probe", true);
    let other = exec_request("exec-esc-session-2", "call-esc-session-2", &other_args);
    let denied = port.execute(&other, CancellationToken::new()).await;
    assert!(
        denied.is_err(),
        "A-5: another escalated prefix must not execute under the session grant"
    );
    assert!(
        recorded.lock().unwrap().is_none(),
        "the unapproved escalated command must never reach the executor"
    );
}
