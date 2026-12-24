use std::net::{TcpListener, TcpStream};
use std::process::Command;

use qaqh_sandbox::{
    NetworkPolicy, SandboxBackend, SandboxCapabilities, SandboxSpec, prepare_pty_launch,
    preflight, wrap_command,
};

fn base_spec(ws: &std::path::Path) -> SandboxSpec {
    let mut spec = SandboxSpec::workspace_write(ws.to_path_buf());
    spec.backend = SandboxBackend::Auto;
    spec.network = NetworkPolicy::Deny;
    spec
}

fn run_sh(spec: &SandboxSpec, script: &str) -> std::process::Output {
    let argv = vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()];
    let mut cmd = Command::new("/usr/bin/false");
    let launch = wrap_command(&mut cmd, &argv, None, &[], spec).expect("wrap_command");
    assert_eq!(launch.backend, SandboxBackend::MacosSeatbelt);
    assert!(launch.request.is_none());
    cmd.env_clear();
    cmd.envs(launch.wrapper_env.expect("wrapper_env must be set"));
    cmd.output().expect("run sandboxed command")
}

#[test]
fn macos_seatbelt_allows_workspace_and_blocks_outside_and_protected_paths() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(tmp.path()).expect("canonicalize tempdir");
    let ws = root.join("ws");
    let outside = root.join("outside");
    let ro_sub = ws.join("ro");
    std::fs::create_dir_all(ws.join(".git")).expect("mkdir .git");
    std::fs::create_dir_all(ws.join(".qaqh")).expect("mkdir .qaqh");
    std::fs::create_dir_all(ws.join("sessions")).expect("mkdir sessions");
    std::fs::create_dir_all(&ro_sub).expect("mkdir ro");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    std::fs::write(ws.join("qaqh.db"), "secret-db").expect("write db");
    std::fs::write(ws.join("sessions").join("s1.json"), "secret-session").expect("write session");

    let mut spec = base_spec(&ws);
    spec.deny_write_paths.push(ro_sub.clone());

    let ok_path = ws.join("ok.txt");
    let ok = run_sh(&spec, &format!("echo hello > '{}'", ok_path.display()));
    assert!(
        ok.status.success(),
        "workspace write failed: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(ok_path.exists());

    for (label, target) in [
        ("outside", outside.join("escape.txt")),
        (".git", ws.join(".git").join("pwn")),
        (".qaqh", ws.join(".qaqh").join("pwn")),
        ("qaqh.db", ws.join("qaqh.db")),
        ("deny_write_paths", ro_sub.join("pwn")),
    ] {
        let out = run_sh(&spec, &format!("echo pwn > '{}'", target.display()));
        assert!(!out.status.success(), "{label} write must fail");
        if label != "qaqh.db" {
            assert!(!target.exists(), "{label} target must not be created");
        }
    }
    assert_eq!(
        std::fs::read_to_string(ws.join("qaqh.db")).expect("db intact"),
        "secret-db"
    );

    let read_db = run_sh(&spec, &format!("/bin/cat '{}'", ws.join("qaqh.db").display()));
    assert!(!read_db.status.success(), "qaqh.db read must fail");
    assert!(!String::from_utf8_lossy(&read_db.stdout).contains("secret-db"));

    let read_sess = run_sh(
        &spec,
        &format!("/bin/cat '{}'", ws.join("sessions").join("s1.json").display()),
    );
    assert!(!read_sess.status.success(), "sessions read must fail");
    assert!(!String::from_utf8_lossy(&read_sess.stdout).contains("secret-session"));
}

#[test]
fn macos_seatbelt_blocks_loopback_network_when_denied() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = std::fs::canonicalize(tmp.path()).expect("canonicalize tempdir");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let port = listener.local_addr().expect("local addr").port();

    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_ok(),
        "host must reach local listener"
    );

    let spec = base_spec(&ws);
    let out = run_sh(&spec, &format!("/usr/bin/nc -z -w 1 127.0.0.1 {port}"));
    assert!(!out.status.success(), "sandbox must block loopback network");
}

#[test]
fn macos_seatbelt_rejects_dyld_and_ld_hijack_env_and_prepares_pty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = std::fs::canonicalize(tmp.path()).expect("canonicalize tempdir");
    let spec = base_spec(&ws);
    let argv = vec!["/bin/sh".to_owned(), "-c".to_owned(), "echo ok".to_owned()];

    for key in ["DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH", "LD_PRELOAD"] {
        let mut cmd = Command::new("/usr/bin/false");
        assert!(
            wrap_command(&mut cmd, &argv, None, &[(key.to_owned(), "/evil.dylib".to_owned())], &spec)
                .is_err(),
            "wrap_command must reject {key}"
        );
        assert!(
            prepare_pty_launch(&argv, None, &[(key.to_owned(), "/evil.dylib".to_owned())], &spec)
                .is_err(),
            "prepare_pty_launch must reject {key}"
        );
    }

    let pty = prepare_pty_launch(&argv, None, &[], &spec).expect("prepare_pty_launch");
    assert_eq!(pty.backend, SandboxBackend::MacosSeatbelt);
    assert_eq!(pty.argv.first().map(String::as_str), Some("/usr/bin/sandbox-exec"));
    assert!(pty.wrapper_env.is_some());
}

#[test]
fn macos_preflight_issues_behavioral_enforcement_proof() {
    let report = preflight::run_blocking();
    assert_eq!(
        report.state,
        preflight::SandboxPreflightState::Completed,
        "preflight failed: {:?}",
        report.steps
    );
    assert_eq!(report.effective_backend, SandboxBackend::MacosSeatbelt);
    assert!(report.filesystem_write_enforced);
    assert!(report.network_isolation_enforced);

    let proof = preflight::enforcement_proof().expect("proof issued");
    assert!(proof.holds_for(SandboxBackend::MacosSeatbelt));
    assert!(proof.write_enforced());
    assert!(proof.read_enforced());
    assert!(proof.network_enforced());

    let caps = SandboxCapabilities::detect();
    assert!(caps.write_isolation_proven(&proof));
    assert!(caps.network_isolation);
}
