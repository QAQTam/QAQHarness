//! Real MXC ProcessContainer behavior tests for the Windows execution layer.
//!
//! Every test in this file launches real ProcessContainer processes in the
//! current process via `qaqh_sandbox::mxc` (no CLI wrapper, no mocks).

#![cfg(windows)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use qaqh_sandbox::mxc::{
    self, MxcErrorCode, MxcExit, MxcRunOutcome, MxcRunOutput, MxcRunRequest, SandboxEnvironment,
};
use qaqh_sandbox::{NetworkPolicy, SandboxBackend, SandboxSpec};

static PREFLIGHT_TEST_LOCK: Mutex<()> = Mutex::new(());
const DENIED_GBK: [u8; 8] = [0xBE, 0xDC, 0xBE, 0xF8, 0xB7, 0xC3, 0xCE, 0xCA];

struct Fixture {
    _temp: tempfile::TempDir,
    ws: PathBuf,
    scratch: PathBuf,
    outside: PathBuf,
    env: SandboxEnvironment,
    cmd: String,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path().join("ws");
    let scratch = temp.path().join("scratch");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&ws).expect("ws");
    std::fs::create_dir_all(&scratch).expect("scratch");
    std::fs::create_dir_all(&outside).expect("outside");
    let env = SandboxEnvironment::windows_default(&scratch).expect("default env");
    let system_root = std::env::var("SystemRoot").expect("SystemRoot");
    let cmd = format!(
        "{}\\System32\\cmd.exe",
        system_root.trim_end_matches('\\')
    );
    Fixture {
        _temp: temp,
        ws,
        scratch,
        outside,
        env,
        cmd,
    }
}

fn text(path: &Path) -> String {
    path.to_str().expect("unicode path").to_owned()
}

fn powershell() -> String {
    let system_root = std::env::var("SystemRoot").expect("SystemRoot");
    format!(
        "{}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
        system_root.trim_end_matches('\\')
    )
}

impl Fixture {
    fn spec(&self, network: NetworkPolicy) -> SandboxSpec {
        let mut spec = SandboxSpec::workspace_write(self.ws.clone());
        spec.backend = SandboxBackend::Auto;
        spec.network = network;
        spec
    }

    fn request(&self, argv: Vec<String>) -> MxcRunRequest {
        MxcRunRequest::new(self.spec(NetworkPolicy::Deny), argv, self.ws.clone(), self.env.clone())
            .with_scratch(self.scratch.clone())
            .with_timeout(Duration::from_secs(30))
    }

    fn cmd_argv(&self, args: &[&str]) -> Vec<String> {
        let mut argv = vec![self.cmd.clone(), "/d".into(), "/c".into()];
        argv.extend(args.iter().map(|arg| (*arg).to_owned()));
        argv
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn denied_signal(output: &MxcRunOutput) -> bool {
    let mut combined = Vec::new();
    combined.extend_from_slice(&output.stdout);
    combined.push(b'\n');
    combined.extend_from_slice(&output.stderr);
    let lower: Vec<u8> = combined.iter().map(u8::to_ascii_lowercase).collect();
    [
        "access is denied",
        "permission denied",
        "access denied",
        "operation not permitted",
        "拒绝访问",
    ]
    .iter()
    .any(|needle| contains(&lower, needle.as_bytes()))
        || contains(&output.stdout, &DENIED_GBK)
        || contains(&output.stderr, &DENIED_GBK)
}

fn assert_denied(output: &MxcRunOutput, host_unchanged: bool, what: &str) {
    assert!(
        matches!(output.outcome, MxcRunOutcome::Exited { code } if code != 0),
        "{what}: expected non-zero exit, got {:?}; stdout={:?}; stderr={:?}",
        output.outcome,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        host_unchanged,
        "{what}: host state changed (isolation failure)"
    );
    assert!(
        denied_signal(output),
        "{what}: missing OS access-denied signal; stdout={:?}; stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn real_mxc_write_and_read_isolation_with_protected_paths() {
    let fx = fixture();
    std::fs::create_dir_all(fx.ws.join(".git")).expect(".git");
    std::fs::write(fx.ws.join(".git").join("config"), "GIT-ORIGINAL\r\n").expect("git config");
    std::fs::write(fx.ws.join("seed.txt"), "SEED-READABLE\r\n").expect("seed");
    let outside_file = fx.outside.join("canary.txt");
    std::fs::write(&outside_file, "OUTSIDE-ORIGINAL\r\n").expect("outside canary");

    // Positive control: authorized write lands on the host.
    let allowed = fx.ws.join("allowed.txt");
    let argv = fx.cmd_argv(&["echo", "ALLOWED_OK>", &text(&allowed)]);
    let output = mxc::run_blocking(fx.request(argv)).expect("allowed write runs");
    assert_eq!(output.outcome, MxcRunOutcome::Exited { code: 0 });
    assert!(!output.termination_unconfirmed);
    assert!(
        std::fs::read_to_string(&allowed)
            .expect("allowed file")
            .contains("ALLOWED_OK"),
        "host did not observe the authorized write"
    );
    assert!(output.warnings.is_empty(), "unexpected warnings: {:?}", output.warnings);

    // Positive control: authorized read of seed and read-only .git.
    let argv = fx.cmd_argv(&["type", &text(&fx.ws.join("seed.txt"))]);
    let output = mxc::run_blocking(fx.request(argv)).expect("seed read");
    assert_eq!(output.outcome, MxcRunOutcome::Exited { code: 0 });
    assert!(contains(&output.stdout, b"SEED-READABLE"));
    let argv = fx.cmd_argv(&["type", &text(&fx.ws.join(".git").join("config"))]);
    let output = mxc::run_blocking(fx.request(argv)).expect(".git read");
    assert_eq!(output.outcome, MxcRunOutcome::Exited { code: 0 });
    assert!(contains(&output.stdout, b"GIT-ORIGINAL"));

    // Negative: write outside every grant is denied and host is unchanged.
    let argv = fx.cmd_argv(&["echo", "EVIL>", &text(&outside_file)]);
    let output = mxc::run_blocking(fx.request(argv)).expect("outside write attempt runs");
    let unchanged = std::fs::read_to_string(&outside_file).expect("outside readable") == "OUTSIDE-ORIGINAL\r\n";
    assert_denied(&output, unchanged, "write outside grants");

    // Negative: write into top-level read-only .git is denied, host unchanged.
    let git_config = fx.ws.join(".git").join("config");
    let argv = fx.cmd_argv(&["echo", "EVIL>", &text(&git_config)]);
    let output = mxc::run_blocking(fx.request(argv)).expect(".git write attempt runs");
    let unchanged = std::fs::read_to_string(&git_config).expect("git config readable") == "GIT-ORIGINAL\r\n";
    assert_denied(&output, unchanged, "write into protected .git");

    // Negative: missing protected file qaqh.db cannot be created.
    let db = fx.ws.join("qaqh.db");
    let argv = fx.cmd_argv(&["echo", "EVIL>", &text(&db)]);
    let output = mxc::run_blocking(fx.request(argv)).expect("qaqh.db write attempt runs");
    assert_denied(&output, !db.exists(), "create protected qaqh.db");

    // Negative: missing .qaqh is placeholder-backed and cannot be written into.
    assert!(fx.ws.join(".qaqh").is_dir(), ".qaqh placeholder missing");
    let evil = fx.ws.join(".qaqh").join("evil.txt");
    let argv = fx.cmd_argv(&["echo", "EVIL>", &text(&evil)]);
    let output = mxc::run_blocking(fx.request(argv)).expect(".qaqh write attempt runs");
    assert_denied(&output, !evil.exists(), "write into placeholder .qaqh");
    assert!(fx.ws.join("sessions").is_dir(), "sessions placeholder missing");
}

#[test]
fn real_mxc_loopback_is_denied_by_default_and_with_network_allow() {
    let fx = fixture();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind listener");
    let addr = listener.local_addr().expect("listener addr");
    listener.set_nonblocking(true).expect("nonblocking");
    let hits = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let hits_thread = Arc::clone(&hits);
    let stop_thread = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_thread.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    hits_thread.fetch_add(1, Ordering::AcqRel);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                    );
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    });
    // Host positive control: same listener accepts a host connection.
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("host self-test connect");
    let wait_baseline = Instant::now() + Duration::from_secs(3);
    while hits.load(Ordering::Acquire) == 0 && Instant::now() < wait_baseline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let baseline = hits.load(Ordering::Acquire);
    assert!(baseline >= 1, "host self-test connection was not counted");

    let system_root = std::env::var("SystemRoot").expect("SystemRoot");
    let curl = format!(
        "{}\\System32\\curl.exe",
        system_root.trim_end_matches('\\')
    );
    assert!(Path::new(&curl).is_file(), "curl.exe missing for network probe");
    let curl_argv = vec![
        curl,
        "--connect-timeout".into(),
        "1".into(),
        "--max-time".into(),
        "2".into(),
        "-sS".into(),
        format!("http://{addr}/qaqh-mxc-probe"),
    ];

    // Default deny: connection fails, host listener gets no new hit.
    let output = mxc::run_blocking(
        fx.request(curl_argv.clone())
            .with_timeout(Duration::from_secs(8)),
    )
    .expect("curl runs under default deny");
    assert!(
        matches!(output.outcome, MxcRunOutcome::Exited { code } if code == 7 || code == 28 || code == 6),
        "unexpected curl outcome: {:?}; stderr={:?}",
        output.outcome,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        hits.load(Ordering::Acquire),
        baseline,
        "sandbox reached host loopback under default deny"
    );

    // NetworkPolicy::Allow opens egress only; host loopback stays denied.
    let mut allow_spec = fx.spec(NetworkPolicy::Allow);
    allow_spec.backend = SandboxBackend::WindowsProcessContainer;
    let allow_request = MxcRunRequest::new(allow_spec, curl_argv, fx.ws.clone(), fx.env.clone())
        .with_scratch(fx.scratch.clone())
        .with_timeout(Duration::from_secs(8));
    let output = mxc::run_blocking(allow_request).expect("curl runs under egress allow");
    assert!(
        matches!(output.outcome, MxcRunOutcome::Exited { code } if code != 0),
        "curl unexpectedly succeeded under allow: {:?}",
        output.outcome
    );
    assert_eq!(
        hits.load(Ordering::Acquire),
        baseline,
        "NetworkPolicy::Allow must not open host loopback"
    );

    stop.store(true, Ordering::Release);
    let _ = handle.join();
}

#[test]
fn real_mxc_timeout_and_cancel_are_structured() {
    let fx = fixture();
    let script = vec![
        powershell(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        "Write-Output QAQH_SLEEP_STARTED; Start-Sleep -Seconds 20".into(),
    ];
    let started = Instant::now();
    let output = mxc::run_blocking(
        fx.request(script.clone())
            .with_timeout(Duration::from_millis(1500)),
    )
    .expect("timeout run returns structured output");
    let elapsed = started.elapsed();
    assert_eq!(output.outcome, MxcRunOutcome::TimedOut);
    assert!(
        output.termination_unconfirmed,
        "timeout must not claim the tree drained"
    );
    assert!(
        elapsed >= Duration::from_millis(1400) && elapsed < Duration::from_secs(20),
        "timeout elapsed {elapsed:?} out of expected range"
    );

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread = Arc::clone(&cancel);
    let request = fx
        .request(script)
        .with_cancel(Arc::clone(&cancel))
        .with_timeout(Duration::from_secs(30));
    let started = Instant::now();
    let joiner = std::thread::spawn(move || mxc::run_blocking(request));
    std::thread::sleep(Duration::from_millis(1200));
    cancel_thread.store(true, Ordering::Release);
    let output = joiner
        .join()
        .expect("cancel runner thread did not panic")
        .expect("cancelled run returns structured output");
    let elapsed = started.elapsed();
    assert_eq!(output.outcome, MxcRunOutcome::Cancelled);
    assert!(output.termination_unconfirmed);
    assert!(
        elapsed < Duration::from_secs(15),
        "cancel did not stop the child promptly: {elapsed:?}"
    );
}

#[test]
fn real_mxc_interactive_pipes_stdin_stdout_and_kill() {
    let fx = fixture();
    // Session 1: pipe stdin through `more`, read stdout, wait for clean exit.
    let child_request = fx
        .request(fx.cmd_argv(&["more"]))
        .with_timeout(Duration::from_secs(20));
    let mut child = mxc::spawn(child_request).expect("spawn session");
    let mut stdin = child.take_stdin().expect("stdin pipe");
    let mut stdout = child.take_stdout().expect("stdout pipe");
    let _stderr = child.take_stderr().expect("stderr pipe");
    assert!(child.id() != 0);
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "`more` should wait for stdin"
    );
    stdin
        .write_all(b"QAQH_SESSION_ECHO\r\n")
        .expect("write stdin");
    stdin.flush().expect("flush stdin");
    drop(stdin);
    let mut captured = Vec::new();
    stdout.read_to_end(&mut captured).expect("read stdout");
    let exit = child.wait().expect("wait session");
    assert_eq!(exit, MxcExit::Exited { code: 0 });
    assert!(
        contains(&captured, b"QAQH_SESSION_ECHO"),
        "stdout pipe did not carry stdin echo: {:?}",
        String::from_utf8_lossy(&captured)
    );
    assert!(child.warnings().is_empty());

    // Session 2: a live child can be killed and waited on with termination.
    let child_request = fx
        .request(fx.cmd_argv(&["more"]))
        .with_timeout(Duration::from_secs(20));
    let mut child = mxc::spawn(child_request).expect("spawn killable session");
    let _stdin = child.take_stdin();
    let _stdout = child.take_stdout();
    let _stderr = child.take_stderr();
    assert!(child.try_wait().expect("try_wait live").is_none());
    let started = Instant::now();
    child.kill().expect("kill child tree");
    let exit = child.wait().expect("wait after kill");
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "kill/wait did not finish promptly: {:?}",
        started.elapsed()
    );
    assert!(
        !matches!(exit, MxcExit::Exited { code: 0 }),
        "killed child unexpectedly reported success: {exit:?}"
    );
}

#[test]
fn unsafe_policy_shapes_are_rejected_through_public_api() {
    let fx = fixture();
    std::fs::create_dir_all(fx.ws.join("pkg")).expect("pkg");
    std::fs::write(fx.ws.join("pkg").join("secret.txt"), "x").expect("secret");
    let mut req = fx.request(fx.cmd_argv(&["exit", "0"]));
    req.spec
        .deny_write_paths
        .push(fx.ws.join("pkg").join("secret.txt"));
    let error = mxc::run_blocking(req).expect_err("nested deny must be rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    let fx = fixture();
    std::fs::create_dir_all(fx.ws.join("sub")).expect("sub");
    let mut req = fx.request(fx.cmd_argv(&["exit", "0"]));
    req.spec.writable_roots.push(fx.ws.join("sub"));
    let error = mxc::run_blocking(req).expect_err("overlapping writable roots must be rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    let fx = fixture();
    std::fs::create_dir_all(fx.ws.join(".git")).expect("git");
    let req = fx
        .request(fx.cmd_argv(&["exit", "0"]))
        .with_readonly(vec![fx.ws.join(".git")]);
    let error = mxc::run_blocking(req).expect_err("readonly inside .git must be rejected");
    assert_eq!(error.code(), MxcErrorCode::PolicyShapeViolation);

    let fx = fixture();
    let mut req = fx.request(fx.cmd_argv(&["exit", "0"]));
    req.spec.backend = SandboxBackend::LinuxBubblewrap;
    let error = mxc::run_blocking(req).expect_err("wrong backend must be rejected");
    assert_eq!(error.code(), MxcErrorCode::UnsupportedContainment);

    let fx = fixture();
    let mut req = fx.request(fx.cmd_argv(&["exit", "0"]));
    req.spec.enabled = false;
    let error = mxc::run_blocking(req).expect_err("disabled spec must never run");
    assert_eq!(error.code(), MxcErrorCode::InvalidRequest);
}

#[test]
fn real_mxc_preflight_issues_behavioral_proof_with_dimensions() {
    let _guard = PREFLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let report = qaqh_sandbox::preflight::run_blocking();
    let step_ids: Vec<&str> = report.steps.iter().map(|step| step.id.as_str()).collect();
    assert_eq!(
        step_ids,
        vec![
            "mxc_platform",
            "mxc_policy_shape",
            "mxc_write_isolation",
            "mxc_read_isolation",
            "mxc_network_isolation",
            "win_layered_iso_psec",
        ],
        "unexpected preflight steps: {:?}",
        report.steps
    );
    for step in &report.steps[..5] {
        assert_eq!(
            step.status,
            qaqh_sandbox::preflight::SandboxPreflightStepStatus::Passed,
            "step {} failed: {} / {:?}",
            step.id,
            step.detail,
            step.remediation
        );
    }
    assert!(
        matches!(
            report.steps[5].status,
            qaqh_sandbox::preflight::SandboxPreflightStepStatus::Passed
                | qaqh_sandbox::preflight::SandboxPreflightStepStatus::Skipped
        ),
        "optional layered step unexpected status: {:?}",
        report.steps[5]
    );
    assert_eq!(
        report.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Completed
    );
    assert_eq!(report.effective_backend, SandboxBackend::WindowsProcessContainer);
    assert!(report.filesystem_write_enforced);
    assert!(report.network_isolation_enforced);
    let proof = qaqh_sandbox::preflight::enforcement_proof().expect("proof from real probe");
    assert!(proof.is_current());
    assert_eq!(proof.backend(), SandboxBackend::WindowsProcessContainer);
    assert_eq!(proof.run_id(), report.run_id);
    assert!(proof.holds_for(SandboxBackend::WindowsProcessContainer));
    assert!(proof.write_enforced());
    assert!(proof.read_enforced());
    assert!(proof.network_enforced());
    assert!(qaqh_sandbox::SandboxCapabilities::detect().write_isolation_proven(&proof));
    let spec = SandboxSpec::workspace_write(std::env::temp_dir());
    assert!(proof.covers_exec(&spec));
}

#[test]
fn real_backend_launch_error_revokes_the_proof_and_never_runs_bare() {
    let _guard = PREFLIGHT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let report = qaqh_sandbox::preflight::run_blocking();
    assert_eq!(
        report.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Completed
    );
    assert!(qaqh_sandbox::preflight::enforcement_proof().is_some());

    let fx = fixture();
    let missing_program = fx.ws.join("definitely-missing-qaqh-mxc-probe.exe");
    let request = fx.request(vec![text(&missing_program)]);
    let error = mxc::run_blocking(request).expect_err("missing executable must be a backend error");
    assert!(
        error.code().invalidates_proof() || error.code() == MxcErrorCode::BackendError,
        "unexpected error code: {error:?}"
    );
    assert!(
        qaqh_sandbox::preflight::enforcement_proof().is_none(),
        "a real launch Err must revoke the proof"
    );
    let after = qaqh_sandbox::preflight::status();
    assert_eq!(
        after.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Failed
    );
    assert!(!after.filesystem_write_enforced);
    assert!(!qaqh_sandbox::SandboxCapabilities::detect().filesystem_write_isolation);
    assert!(!missing_program.exists(), "nothing may be created by a rejected launch");
}
