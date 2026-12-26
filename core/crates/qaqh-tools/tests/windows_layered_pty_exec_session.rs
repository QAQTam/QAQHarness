//! Real Windows 11 26H2 end-to-end test for `ExecSessionManager` routing
//! `tty=true` sandboxed sessions through `IsoPtySession` (Variant C ConPTY × PSEC)
//! with session-scoped `AgentUser` pooling and clean teardown (ADR-0090 M2-4).

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_protocol::domain::ExecOutputSource;
use qaqh_tool_core::execution_contract::ExecSessionId;
use qaqh_tools::process::exec_session::capture::ExecOutputWatermark;
use qaqh_tools::process::exec_session::{
    ExecSessionManager, ExecSessionPublisher, ExecSessionStart, ExecSessionView, iso_pty_session,
};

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

#[test]
fn exec_session_manager_runs_windows_sandboxed_tty_in_layered_conpty_psec() {
    if !qaqh_sandbox::win_iso::is_available() {
        eprintln!("skipping windows_layered_pty_exec_session: IsolationSession unavailable");
        return;
    }

    // Recover any stale orphan from prior crashed runs before starting.
    let _ = qaqh_sandbox::win_iso::recover_orphans_on_startup();

    qaqh_sandbox::set_helper_path(PathBuf::from(env!(
        "CARGO_BIN_EXE_qaqh-tools-sandbox-exec"
    )));

    struct EvictGuard(&'static str);
    impl Drop for EvictGuard {
        fn drop(&mut self) {
            iso_pty_session::evict_session(self.0);
        }
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let git_dir = ws.join(".git");
    std::fs::create_dir_all(&git_dir).expect("create .git");
    std::fs::write(git_dir.join("config"), "KEEP_GIT\n").expect("seed .git");

    let manager = ExecSessionManager::new();
    let owner = "ses-m2-layered-pty-e2e";
    let _evict = EvictGuard(owner);
    let git_pwn = git_dir.join("pwn.txt");
    let ps_cmd = format!(
        concat!(
            "$g=(& 'C:\\Windows\\System32\\whoami.exe' /groups) -join ' '; ",
            "Write-Output ('IS_OUT_REDIR=' + [Console]::IsOutputRedirected); ",
            "Write-Output ('TOKEN_LOW=' + ($g -match 'S-1-16-4096') + ' TOKEN_AGENT=' + ($g -match 'S-1-5-32-586')); ",
            "try {{ [IO.File]::WriteAllText('{git}', 'PWN'); Write-Output 'GIT_WRITE=ALLOWED' }} catch {{ Write-Output 'GIT_WRITE=DENIED' }}; ",
            "exit 0"
        ),
        git = git_pwn.display().to_string().replace('\'', "''"),
    );

    let publisher = Arc::new(CapturePublisher::default());
    let start = ExecSessionStart {
        owner_session_id: owner.to_owned(),
        origin_turn_id: "turn_1".to_owned(),
        origin_call_id: "call_1".to_owned(),
        command: "layered-pty-probe".to_owned(),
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
        yield_time_ms: 15_000,
        timeout_ms: Some(25_000),
        max_output_bytes: 32_768,
        cancellation: Arc::new(AtomicBool::new(false)),
    };

    let res = manager
        .start(start, Arc::clone(&publisher) as Arc<dyn ExecSessionPublisher>)
        .expect("start layered PTY exec_session");

    let view = publisher
        .last_view
        .lock()
        .unwrap()
        .clone()
        .expect("publisher must capture ExecSessionView");
    assert!(
        view.tty,
        "layered ConPTY×PSEC exec_session must honestly report tty=true"
    );
    let combined = res.output.clone();
    assert!(
        combined.contains("IS_OUT_REDIR=False"),
        "expected real ConPTY (not redirected pipe), got:\n{combined}"
    );
    assert!(
        combined.contains("TOKEN_LOW=True TOKEN_AGENT=True"),
        "expected Low IL + S-1-5-32-586, got:\n{combined}"
    );
    assert!(
        combined.contains("GIT_WRITE=DENIED"),
        "expected .git write denied inside layered PTY, got:\n{combined}"
    );
    assert!(!git_pwn.exists());
}
