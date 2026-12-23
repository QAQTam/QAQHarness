use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use qaqh_sandbox::{
    HELPER_SUBCOMMAND, NetworkPolicy, SandboxBackend, SandboxCapabilities, SandboxRequest,
    SandboxSpec,
};

fn configure_helper() -> PathBuf {
    let helper = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    qaqh_sandbox::set_helper_path(helper.clone());
    helper
}

fn minimal_env() -> Vec<(String, String)> {
    vec![("PATH".into(), "/usr/bin:/bin".into())]
}

fn run_helper(request: &SandboxRequest) -> std::process::Output {
    let helper = configure_helper();
    let mut child = Command::new(helper)
        .arg(HELPER_SUBCOMMAND)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sandbox helper");
    let payload = serde_json::to_vec(request).expect("serialize request");
    child
        .stdin
        .take()
        .expect("helper stdin")
        .write_all(&payload)
        .expect("write helper request");
    child.wait_with_output().expect("wait helper")
}

fn run_wrapped(spec: &SandboxSpec, cwd: &std::path::Path, argv: &[String]) -> std::process::Output {
    configure_helper();
    let mut command = Command::new("sh");
    let cwd_s = cwd.to_string_lossy().into_owned();
    let env = minimal_env();
    let launch = qaqh_sandbox::wrap_command(&mut command, argv, Some(&cwd_s), &env, spec)
        .expect("wrap command");
    let program = command.get_program().to_owned();
    assert!(
        std::path::Path::new(&program).is_absolute(),
        "wrapper argv[0] must be absolute, got {program:?}"
    );
    command.env_clear();
    command.envs(launch.wrapper_env.expect("wrapper_env must be set"));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn wrapped command");
    if let Some(req) = launch.request {
        child
            .stdin
            .take()
            .expect("wrapper stdin")
            .write_all(&req)
            .expect("write wrapped request");
    }
    child.wait_with_output().expect("wait wrapped command")
}

fn landlock_spec(workspace: &std::path::Path) -> SandboxSpec {
    SandboxSpec {
        enabled: true,
        backend: SandboxBackend::LinuxLandlockSeccomp,
        writable_roots: vec![workspace.to_path_buf()],
        writable_files: Vec::new(),
        deny_write_paths: Vec::new(),
        network: NetworkPolicy::Deny,
        max_open_files: Some(1024),
        redirect: false,
        workspace_root: None,
    }
}

fn bwrap_spec(workspace: &std::path::Path) -> SandboxSpec {
    SandboxSpec {
        enabled: true,
        backend: SandboxBackend::LinuxBubblewrap,
        writable_roots: vec![workspace.to_path_buf()],
        writable_files: Vec::new(),
        deny_write_paths: Vec::new(),
        network: NetworkPolicy::Deny,
        max_open_files: Some(1024),
        redirect: false,
        workspace_root: Some(workspace.to_path_buf()),
    }
}

#[test]
fn workspace_write_is_allowed_and_outside_write_is_denied() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let inside = workspace.join("inside.txt");
    let outside = tmp.path().join("outside.txt");
    let request = SandboxRequest {
        spec: landlock_spec(&workspace),
        argv: vec![
            "sh".into(),
            "-c".into(),
            "printf inside > \"$1\"; printf outside > \"$2\"".into(),
            "qaqh-sandbox-test".into(),
            inside.to_string_lossy().into_owned(),
            outside.to_string_lossy().into_owned(),
        ],
        env: minimal_env(),
    };

    let output = run_helper(&request);
    assert!(
        inside.is_file(),
        "workspace write should succeed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !outside.exists(),
        "outside workspace write must be denied: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "shell should report the denied redirection"
    );
}

#[test]
fn network_denial_blocks_ipv4_ipv6_and_af_unix() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let helper = configure_helper();
    let request = SandboxRequest {
        spec: landlock_spec(&workspace),
        argv: vec![helper.to_string_lossy().into_owned(), "--probe-network".into()],
        env: minimal_env(),
    };

    let output = run_helper(&request);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(23),
        "network probe must exit 23: stdout={} stderr={stderr}",
        String::from_utf8_lossy(&output.stdout),
    );
    assert!(stderr.contains("ipv4="), "missing ipv4 denial: {stderr}");
    assert!(stderr.contains("ipv6="), "missing ipv6 denial: {stderr}");
    assert!(stderr.contains("af_unix="), "missing af_unix denial: {stderr}");
}

#[test]
fn unknown_helper_subcommand_fails_closed() {
    let helper = configure_helper();
    let output = Command::new(helper)
        .arg("__not-a-real-subcommand")
        .output()
        .expect("run helper with unknown subcommand");
    assert!(!output.status.success(), "unknown subcommand must fail closed");
}

#[test]
fn bubblewrap_workspace_write_denies_outside_write() {
    let capabilities = SandboxCapabilities::detect();
    if !capabilities.bubblewrap {
        eprintln!("skipping bwrap test: {}", capabilities.detail);
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let inside = workspace.join("inside.txt");
    let outside = tmp.path().join("outside.txt");
    let argv = vec![
        "sh".into(),
        "-c".into(),
        "printf inside > \"$1\"; printf outside > \"$2\"".into(),
        "qaqh-bwrap-test".into(),
        inside.to_string_lossy().into_owned(),
        outside.to_string_lossy().into_owned(),
    ];
    let output = run_wrapped(&bwrap_spec(&workspace), &workspace, &argv);

    assert!(
        inside.is_file(),
        "bwrap workspace write should succeed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !outside.exists(),
        "bwrap outside write must be denied: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "bwrap should report the denied redirection"
    );
}

#[test]
fn bubblewrap_protects_top_level_control_plane_and_blocks_canary_reads() {
    let capabilities = SandboxCapabilities::detect();
    if !capabilities.bubblewrap {
        eprintln!("skipping bwrap test: {}", capabilities.detail);
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".git").join("hooks")).expect("git hooks");
    std::fs::create_dir_all(workspace.join(".qaqh")).expect("qaqh dir");
    std::fs::write(workspace.join(".git").join("config"), "[core]\n").expect("git config");
    let canary = tmp.path().join("secret-canary.txt");
    std::fs::write(&canary, "TOP-SECRET").expect("canary");

    let argv = vec![
        "sh".into(),
        "-c".into(),
        concat!(
            "if printf pwn > \"$1\" 2>/dev/null; then exit 10; fi; ",
            "if printf pwn > \"$2\" 2>/dev/null; then exit 11; fi; ",
            "if printf pwn > \"$3\" 2>/dev/null; then exit 12; fi; ",
            "if printf pwn > \"$4\" 2>/dev/null; then exit 13; fi; ",
            "if cat \"$5\" >/dev/null 2>&1; then exit 14; fi; ",
            "cat \"$2\" >/dev/null || exit 15; ",
            "exit 0"
        )
        .into(),
        "qaqh-bwrap-protect".into(),
        workspace.join(".git").join("hooks").join("pre-commit").to_string_lossy().into_owned(),
        workspace.join(".git").join("config").to_string_lossy().into_owned(),
        workspace.join(".qaqh").join("evil").to_string_lossy().into_owned(),
        workspace.join("qaqh.db").to_string_lossy().into_owned(),
        canary.to_string_lossy().into_owned(),
    ];
    let output = run_wrapped(&bwrap_spec(&workspace), &workspace, &argv);
    assert!(
        output.status.success(),
        "bwrap protection check failed (code={:?}): stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!workspace.join(".git").join("hooks").join("pre-commit").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join(".git").join("config")).expect("read config"),
        "[core]\n"
    );
    assert!(!workspace.join(".qaqh").join("evil").exists());
}

#[test]
fn bubblewrap_chains_helper_for_rlimit_and_rejects_hijack_env() {
    let capabilities = SandboxCapabilities::detect();
    if !capabilities.bubblewrap {
        eprintln!("skipping bwrap test: {}", capabilities.detail);
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let spec = bwrap_spec(&workspace);
    let helper = configure_helper();

    // B3: hijack env must be rejected fail-closed.
    let mut cmd = Command::new("sh");
    let err = qaqh_sandbox::wrap_command(
        &mut cmd,
        &["sh".into(), "-c".into(), "true".into()],
        Some(workspace.to_str().unwrap()),
        &[("LD_PRELOAD".into(), "/tmp/evil.so".into())],
        &spec,
    )
    .expect_err("LD_PRELOAD must be rejected");
    assert!(err.contains("LD_PRELOAD"), "unexpected error: {err}");

    // P1-2: RLIMIT_CORE=0 proves helper ran inside bwrap.
    let output = run_wrapped(
        &spec,
        &workspace,
        &["sh".into(), "-c".into(), "ulimit -c".into()],
    );
    assert!(output.status.success(), "stderr={}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "0");

    // Decision 3: AF_UNIX socket creation blocked inside bwrap+seccomp.
    let net_out = run_wrapped(
        &spec,
        &workspace,
        &[helper.to_string_lossy().into_owned(), "--probe-network".into()],
    );
    let stderr = String::from_utf8_lossy(&net_out.stderr);
    assert_eq!(net_out.status.code(), Some(23), "stderr={stderr}");
    assert!(stderr.contains("af_unix="), "stderr={stderr}");
}

#[test]
fn linux_preflight_issues_behavioral_proof() {
    let capabilities = SandboxCapabilities::detect();
    if !capabilities.bubblewrap {
        eprintln!("skipping linux preflight proof test: {}", capabilities.detail);
        return;
    }
    configure_helper();
    let report = qaqh_sandbox::preflight::run_blocking();
    assert_eq!(
        report.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Completed,
        "steps={:?} remediations={:?}",
        report.steps,
        report.remediations
    );
    assert!(report.filesystem_write_enforced);
    assert!(report.network_isolation_enforced);
    let proof = qaqh_sandbox::preflight::enforcement_proof().expect("proof must be issued");
    assert!(proof.holds_for(SandboxBackend::LinuxBubblewrap));
    assert!(proof.write_enforced());
    assert!(proof.read_enforced());
    assert!(proof.network_enforced());
}
