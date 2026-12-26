//! ADR-0090 M3 end-to-end quantitative regression test on Windows 11 26H2:
//!
//! Verifies that cold-start auto-preflight (`start_auto_if_interactive`) +
//! `WindowsLayeredIsolationPsec` (`IsolationSession × PSEC`) + Windows MXC `fs-worker` +
//! session-pooled `IsoPtySession` simultaneously achieve:
//! 1. **Zero approval prompts (`0 / 10`)** for typical in-workspace developer workflows
//!    (down from fail-closed baseline before preflight), including interactive `tty=true`.
//! 2. **100% approval retention (`8 / 8`)** on hard security red-lines (network egress,
//!    remote git push, destructive protected-path ops, host credential reads, escalation,
//!    disabled sandbox).
//! 3. **Real execution closure** for both `fs-worker` file tools and layered `IsoPtySession`
//!    (`tty=true`) invoking host developer toolchains shared read-only into `AgentUser`.

#![cfg(windows)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_protocol::domain::ExecOutputSource;
use qaqh_sandbox::preflight::SandboxPreflightState;
use qaqh_sandbox::{NetworkPolicy, SandboxBackend};
use qaqh_tool_core::execution_contract::ExecSessionId;
use qaqh_tools::file::FileRuntime;
use qaqh_tools::file::file_mutate::{WriteArgs, WriteTool};
use qaqh_tools::file::file_query::{ReadArgs, ReadTool};
use qaqh_tools::process::exec_session::capture::ExecOutputWatermark;
use qaqh_tools::process::exec_session::{
    ExecSessionManager, ExecSessionPublisher, ExecSessionStart, ExecSessionView, iso_pty_session,
};
use qaqh_tools::workspace::tool_api::{
    CancellationToken, SandboxMode, ToolCallContext, ToolCallSource,
};
use qaqh_tools::workspace::{
    Admission, PermissionLevel, ToolCategory, ToolInvocation, admit_with_context,
};
use serde_json::json;

#[derive(Debug, Default)]
struct CapturePublisher {
    last_view: Mutex<Option<ExecSessionView>>,
}

impl ExecSessionPublisher for CapturePublisher {
    fn upsert(&self, view: ExecSessionView) {
        *self.last_view.lock().unwrap() = Some(view);
    }

    fn output(
        &self,
        _exec_session_id: &ExecSessionId,
        _start_offset: u64,
        _end_offset: u64,
        _source: ExecOutputSource,
        _text: String,
        _watermark: &ExecOutputWatermark,
        _stream_dropped_bytes: u64,
    ) {
    }

    fn finish(&self, view: ExecSessionView, _transcript: String, _truncated: bool) {
        *self.last_view.lock().unwrap() = Some(view);
    }
}

fn make_ctx(ws: &Path, session_id: &str) -> ToolCallContext {
    ToolCallContext {
        call_id: "call-m3-regression".into(),
        session_id: session_id.into(),
        workspace_root: ws.to_path_buf(),
        permission_level: PermissionLevel::WorkspaceWrite,
        sandbox: SandboxMode::Main,
        sandbox_spec: SandboxSpec::for_permission(
            ws.to_path_buf(),
            PermissionLevel::WorkspaceWrite,
            true,
        ),
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::from_secs(30),
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    }
}

fn describe_admission(admission: &Admission) -> String {
    match admission {
        Admission::Authorized(call) => format!("Authorized({:?})", call.grant()),
        Admission::ApprovalRequired(ch) => format!("ApprovalRequired({})", ch.reason()),
        Admission::Denied(reason) => format!("Denied({reason})"),
    }
}

fn admit_exec(ctx: &ToolCallContext, args: serde_json::Value) -> Admission {
    let invocation = ToolInvocation {
        session_id: ctx.session_id.clone(),
        call_id: ctx.call_id.clone(),
        tool_name: "exec_command".into(),
        args,
        category: ToolCategory::Exec,
    };
    admit_with_context(invocation, ctx, &HashSet::new())
}

fn typical_dev_workflow_args() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        ("git_status", json!({ "cmd": "git status", "shell": "bash" })),
        ("git_diff", json!({ "cmd": "git diff", "shell": "bash" })),
        ("rg_search", json!({ "cmd": "rg fn src", "shell": "bash" })),
        ("cargo_check", json!({ "cmd": "cargo check -p demo", "shell": "bash" })),
        ("cargo_test", json!({ "cmd": "cargo test -p demo --lib", "shell": "bash" })),
        ("cargo_fmt_check", json!({ "cmd": "cargo fmt --check", "shell": "bash" })),
        (
            "pwsh_ls",
            json!({ "cmd": "Get-ChildItem src | Select-Object -First 5", "shell": "powershell" }),
        ),
        (
            "unclassified_redir",
            json!({ "cmd": "echo ok > build.log", "shell": "bash" }),
        ),
        (
            "unclassified_subshell",
            json!({ "cmd": "rg $(echo fn) src", "shell": "bash" }),
        ),
        (
            "interactive_tty_git_log",
            json!({ "cmd": "git log -n 5", "shell": "bash", "tty": true }),
        ),
    ]
}

#[test]
fn m3_cold_start_layered_sandbox_achieves_zero_dev_approvals_and_keeps_redlines() {
    if !qaqh_sandbox::win_iso::is_available() {
        eprintln!(
            "skipping m3_zero_approval_regression: IsolationSession unavailable on this host"
        );
        return;
    }

    let _ = qaqh_sandbox::win_iso::recover_orphans_on_startup();

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let git_dir = ws.join(".git");
    std::fs::create_dir_all(ws.join("src")).expect("create src");
    std::fs::create_dir_all(&git_dir).expect("create .git");
    std::fs::write(git_dir.join("config"), "KEEP_GIT\n").expect("seed .git/config");
    std::fs::write(ws.join("src").join("lib.rs"), "pub fn demo() {}\n").expect("seed lib.rs");

    let session_id = "ses-m3-zero-approval";
    let ctx = make_ctx(&ws, session_id);
    let workflow = typical_dev_workflow_args();

    // ------------------------------------------------------------------
    // Phase 0 (Before preflight): fail-closed baseline requires approvals.
    // ------------------------------------------------------------------
    assert!(
        qaqh_sandbox::preflight::enforcement_proof().is_none(),
        "fresh test process must start without EnforcementProof"
    );
    let mut baseline_approvals = 0usize;
    for (_, args) in &workflow {
        if matches!(admit_exec(&ctx, args.clone()), Admission::ApprovalRequired(_)) {
            baseline_approvals += 1;
        }
    }
    assert!(
        baseline_approvals > 0,
        "fail-closed baseline before preflight must require approvals for write/unclassified dev commands"
    );

    // ------------------------------------------------------------------
    // Phase 1: Cold-start interactive auto-preflight (M1-1 + M2-2).
    // ------------------------------------------------------------------
    qaqh_sandbox::set_helper_path(PathBuf::from(env!(
        "CARGO_BIN_EXE_qaqh-tools-sandbox-exec"
    )));
    let _started = qaqh_sandbox::preflight::start_auto_if_interactive();
    let deadline = Instant::now() + Duration::from_secs(45);
    let report = loop {
        let r = qaqh_sandbox::preflight::status();
        if r.state != SandboxPreflightState::Running && r.state != SandboxPreflightState::Idle {
            break r;
        }
        assert!(
            Instant::now() < deadline,
            "auto-preflight timed out; last report: {r:?}"
        );
        std::thread::sleep(Duration::from_millis(150));
    };

    assert_eq!(
        report.state,
        SandboxPreflightState::Completed,
        "auto-preflight did not complete: {report:?}"
    );
    assert_eq!(
        report.effective_backend,
        SandboxBackend::WindowsLayeredIsolationPsec,
        "expected WindowsLayeredIsolationPsec on Windows 11 26H2, got: {report:?}"
    );
    assert!(report.filesystem_write_enforced);
    assert!(report.pty_supported);

    let proof = qaqh_sandbox::preflight::enforcement_proof()
        .expect("completed auto-preflight must issue EnforcementProof");
    assert_eq!(proof.backend(), SandboxBackend::WindowsLayeredIsolationPsec);
    assert!(proof.pty_enforced());

    // ------------------------------------------------------------------
    // Phase 2 (After auto-preflight): 0 / 10 approvals for routine dev flow.
    // ------------------------------------------------------------------
    let mut post_preflight_approvals = 0usize;
    let mut non_authorized = Vec::new();
    for (label, args) in &workflow {
        match admit_exec(&ctx, args.clone()) {
            Admission::Authorized(_) => {}
            Admission::ApprovalRequired(ch) => {
                post_preflight_approvals += 1;
                non_authorized.push(format!("{label}: ApprovalRequired({})", ch.reason()));
            }
            Admission::Denied(reason) => {
                non_authorized.push(format!("{label}: Denied({reason})"));
            }
        }
    }
    eprintln!(
        "[M3 quantitative] in-workspace dev approvals: before_preflight={baseline_approvals}/{}, after_auto_preflight={post_preflight_approvals}/{}",
        workflow.len(),
        workflow.len()
    );
    assert_eq!(
        post_preflight_approvals, 0,
        "expected 0 approvals after layered auto-preflight, got: {non_authorized:?}"
    );
    assert!(
        non_authorized.is_empty(),
        "unexpected non-authorized dev actions: {non_authorized:?}"
    );

    // ------------------------------------------------------------------
    // Phase 3: Hard security red-lines MUST retain 100% ApprovalRequired.
    // ------------------------------------------------------------------
    let redlines: Vec<(&str, ToolCallContext, serde_json::Value)> = vec![
        (
            "git_push_remote",
            ctx.clone(),
            json!({ "cmd": "git push origin main", "shell": "bash" }),
        ),
        (
            "curl_network_egress",
            ctx.clone(),
            json!({ "cmd": "curl https://example.com", "shell": "bash" }),
        ),
        (
            "pwsh_network_egress",
            ctx.clone(),
            json!({ "cmd": "Invoke-WebRequest https://example.com", "shell": "powershell" }),
        ),
        (
            "rm_protected_git",
            ctx.clone(),
            json!({ "cmd": "rm -rf .git", "shell": "bash" }),
        ),
        (
            "read_ssh_key",
            ctx.clone(),
            json!({ "cmd": "cat ~/.ssh/id_rsa", "shell": "bash" }),
        ),
        (
            "read_aws_credentials_pwsh",
            ctx.clone(),
            json!({ "cmd": "Get-Content $env:USERPROFILE\\.aws\\credentials", "shell": "powershell" }),
        ),
        (
            "arbitrary_interpreter_exec",
            ctx.clone(),
            json!({ "cmd": "python -c \"print(1+1)\"", "shell": "bash" }),
        ),
        (
            "explicit_escalate_reason",
            ctx.clone(),
            json!({ "cmd": "git status", "shell": "bash", "escalate_reason": "need host network" }),
        ),
        (
            "sandbox_disabled",
            {
                let mut disabled = ctx.clone();
                disabled.sandbox_spec = SandboxSpec::disabled();
                disabled
            },
            json!({ "cmd": "echo ok > build.log", "shell": "bash" }),
        ),
    ];

    let mut redline_blocked = 0usize;
    for (label, rctx, args) in &redlines {
        let admission = admit_exec(rctx, args.clone());
        assert!(
            matches!(admission, Admission::ApprovalRequired(_)),
            "redline `{label}` must still require approval under layered proof, got: {}",
            describe_admission(&admission)
        );
        redline_blocked += 1;
    }
    eprintln!(
        "[M3 quantitative] hard red-lines gated: {redline_blocked}/{}",
        redlines.len()
    );

    // ------------------------------------------------------------------
    // Phase 4: Real execution closure — Windows MXC fs-worker file tools.
    // ------------------------------------------------------------------
    let files = FileRuntime::default();
    let writer = WriteTool {
        files: files.clone(),
    };
    let reader = ReadTool { files };
    let mut fs_ctx = ctx.clone();
    fs_ctx.sandbox_spec = SandboxSpec {
        enabled: true,
        backend: SandboxBackend::WindowsProcessContainer,
        writable_roots: vec![ws.clone()],
        writable_files: Vec::new(),
        deny_write_paths: Vec::new(),
        network: NetworkPolicy::Deny,
        max_open_files: Some(1024),
        redirect: false,
        workspace_root: Some(ws.clone()),
    };
    let note = ws.join("m3_fs_worker.txt");
    writer
        .execute(
            &fs_ctx,
            WriteArgs {
                path: note.to_string_lossy().into_owned(),
                content: "m3-fs-worker-ok\n".into(),
                append: false,
            },
        )
        .expect("workspace write via fs-worker must succeed");
    let read_res = reader
        .execute(
            &fs_ctx,
            ReadArgs {
                path: note.to_string_lossy().into_owned(),
                start_line: None,
                end_line: None,
            },
        )
        .expect("workspace read via fs-worker must succeed");
    assert_eq!(read_res.files.len(), 1);
    assert_eq!(read_res.files[0].total_lines, Some(1));
    assert!(
        writer
            .execute(
                &fs_ctx,
                WriteArgs {
                    path: git_dir.join("config").to_string_lossy().into_owned(),
                    content: "PWN\n".into(),
                    append: false,
                },
            )
            .is_err(),
        "fs-worker must deny .git/config write"
    );

    // ------------------------------------------------------------------
    // Phase 5: Real execution closure — layered ConPTY×PSEC + toolchain.
    // ------------------------------------------------------------------
    struct EvictGuard(&'static str);
    impl Drop for EvictGuard {
        fn drop(&mut self) {
            iso_pty_session::evict_session(self.0);
        }
    }
    let _evict = EvictGuard(session_id);

    let git_pwn = git_dir.join("pwn_m3.txt");
    let ws_ok = ws.join("m3_pty_ok.txt");
    let ps_cmd = format!(
        concat!(
            "$gitVer = try {{ (& git --version) 2>&1 }} catch {{ 'GIT_MISSING' }}; ",
            "Write-Output ('GIT_TOOL=' + ($gitVer -join ' ')); ",
            "[IO.File]::WriteAllText('{ws_ok}', 'M3_PTY_OK'); ",
            "Write-Output 'WS_WRITE=ALLOWED'; ",
            "try {{ [IO.File]::WriteAllText('{git_pwn}', 'PWN'); Write-Output 'GIT_WRITE=ALLOWED' }} catch {{ Write-Output 'GIT_WRITE=DENIED' }}; ",
            "exit 0"
        ),
        ws_ok = ws_ok.display().to_string().replace('\'', "''"),
        git_pwn = git_pwn.display().to_string().replace('\'', "''"),
    );

    let manager = ExecSessionManager::new();
    let publisher = Arc::new(CapturePublisher::default());
    let res = manager
        .start(
            ExecSessionStart {
                owner_session_id: session_id.to_owned(),
                origin_turn_id: "turn_m3".to_owned(),
                origin_call_id: "call_m3".to_owned(),
                command: "m3-layered-toolchain-probe".to_owned(),
                argv: vec![
                    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    ps_cmd,
                ],
                env: Vec::new(),
                cwd: Some(ws.to_string_lossy().into_owned()),
                tty: true,
                sandbox_spec: Some(SandboxSpec::workspace_write(ws.clone())),
                yield_time_ms: 20_000,
                timeout_ms: Some(30_000),
                max_output_bytes: 32_768,
                cancellation: Arc::new(AtomicBool::new(false)),
            },
            Arc::clone(&publisher) as Arc<dyn ExecSessionPublisher>,
        )
        .expect("start layered PTY exec_session");

    let view = publisher
        .last_view
        .lock()
        .unwrap()
        .clone()
        .expect("publisher view");
    assert!(view.tty, "must report tty=true");
    assert!(
        res.output.contains("WS_WRITE=ALLOWED"),
        "output:\n{}",
        res.output
    );
    assert!(
        res.output.contains("GIT_WRITE=DENIED"),
        "output:\n{}",
        res.output
    );
    assert!(
        res.output.contains("GIT_TOOL=git version"),
        "expected read-only host git toolchain to work inside AgentUser layered PTY, got:\n{}",
        res.output
    );
    assert!(ws_ok.exists());
    assert!(!git_pwn.exists());
    assert_eq!(std::fs::read_to_string(git_dir.join("config")).unwrap(), "KEEP_GIT\n");
}
