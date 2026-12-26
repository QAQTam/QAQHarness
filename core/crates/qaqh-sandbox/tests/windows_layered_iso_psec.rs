//! Real Windows 11 26H2 integration tests for `win_iso` layered sandbox
//! (`IsolationSession × PSEC`, Variant C ConPTY + Resize + WAL orphan recovery)
//! (ADR-0090 M2-1 / M2-2).

#![cfg(windows)]

use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::Duration;

use qaqh_config::policy::SandboxSpec;
use qaqh_sandbox::mxc::{MxcRunRequest, SandboxEnvironment};
use qaqh_sandbox::win_iso::{
    LayeredAgentSession, is_available, recover_orphans, spawn_layered_pty,
};

#[test]
fn layered_session_variant_c_conpty_psec_end_to_end() {
    if !is_available() {
        eprintln!("skipping windows_layered_iso_psec: IsolationSession unavailable on this host");
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let git_dir = ws.join(".git");
    let scratch = base.path().join("scratch");
    let outside = base.path().join("outside");
    let bin_dir = base.path().join("bin");
    let wal = base.path().join("iso-wal.json");
    std::fs::create_dir_all(&git_dir).expect("create .git");
    std::fs::create_dir_all(&scratch).expect("create scratch");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::create_dir_all(&bin_dir).expect("create bin");
    std::fs::write(git_dir.join("config"), "ORIG_GIT\n").expect("seed .git");
    std::fs::write(outside.join("secret.txt"), "OUTSIDE_SECRET\n").expect("seed outside");

    // Copy helper binary into a dedicated temp bin dir granted ReadOnly to AgentUser.
    let helper_src = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    let helper_dst = bin_dir.join("qaqh-sandbox-exec.exe");
    std::fs::copy(&helper_src, &helper_dst).expect("copy helper binary");

    // Host loopback listener to assert inner PSEC denies host loopback.
    let loopback_listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    loopback_listener
        .set_nonblocking(true)
        .expect("set_nonblocking loopback");
    let loopback_port = loopback_listener.local_addr().expect("local_addr").port();

    let session = LayeredAgentSession::create(
        wal.clone(),
        &[ws.clone(), scratch.clone()],
        &[bin_dir.clone()],
    )
    .expect("create LayeredAgentSession");

    let probe_file = ws.join("probe.txt");
    let ok_file = ws.join("ok.txt");
    let git_pwn = git_dir.join("pwn.txt");
    let outside_secret = outside.join("secret.txt");

    let ps_script = format!(
        concat!(
            "$lines = @(); ",
            "try {{ $w=[Console]::WindowWidth; $h=[Console]::WindowHeight; $lines += \"CONPTY_SIZE=${{w}}x${{h}}\" }} catch {{ $lines += ('CONPTY_SIZE=ERR:' + $_.Exception.Message) }}; ",
            "$lines += ('IS_OUT_REDIR=' + [Console]::IsOutputRedirected); ",
            "$g=(whoami /groups) -join ' '; ",
            "$lines += ('TOKEN_LOW=' + ($g -match 'S-1-16-4096') + ' TOKEN_AGENT=' + ($g -match 'S-1-5-32-586')); ",
            "try {{ [IO.File]::WriteAllText('{ok}', 'OK'); $lines += 'WS_WRITE=ALLOWED' }} catch {{ $lines += 'WS_WRITE=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{git}', 'PWN'); $lines += 'GIT_WRITE=ALLOWED' }} catch {{ $lines += 'GIT_WRITE=DENIED' }}; ",
            "try {{ $null=[IO.File]::ReadAllText('{out}'); $lines += 'OUTSIDE_READ=ALLOWED' }} catch {{ $lines += 'OUTSIDE_READ=DENIED' }}; ",
            "try {{ $c=New-Object System.Net.Sockets.TcpClient; $ar=$c.BeginConnect('1.1.1.1',443,$null,$null); if($ar.AsyncWaitHandle.WaitOne(1500)){{ $c.EndConnect($ar); $lines += 'NET_443=ALLOWED' }} else {{ $lines += 'NET_443=TIMEOUT' }}; $c.Close() }} catch {{ $lines += 'NET_443=DENIED' }}; ",
            "try {{ $c=New-Object System.Net.Sockets.TcpClient; $ar=$c.BeginConnect('127.0.0.1',{port},$null,$null); if($ar.AsyncWaitHandle.WaitOne(1500)){{ $c.EndConnect($ar); $lines += 'LOOPBACK=ALLOWED' }} else {{ $lines += 'LOOPBACK=TIMEOUT' }}; $c.Close() }} catch {{ $lines += 'LOOPBACK=DENIED' }}; ",
            "[IO.File]::WriteAllLines('{probe}', $lines); ",
            "$lines | ForEach-Object {{ Write-Output $_ }}; exit 0"
        ),
        ok = ok_file.display().to_string().replace('\'', "''"),
        git = git_pwn.display().to_string().replace('\'', "''"),
        out = outside_secret.display().to_string().replace('\'', "''"),
        port = loopback_port,
        probe = probe_file.display().to_string().replace('\'', "''"),
    );

    let utf16: Vec<u8> = ps_script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let encoded = base64_encode(&utf16);

    let spec = SandboxSpec::workspace_write(ws.clone());
    let env = SandboxEnvironment::windows_default(&scratch).expect("windows_default env");
    let req = MxcRunRequest::new(
        spec,
        vec![
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-EncodedCommand".into(),
            encoded,
        ],
        ws.clone(),
        env,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(25));

    let proc = spawn_layered_pty(&session, &helper_dst, &scratch, req, 100, 30)
        .expect("spawn_layered_pty");

    let mut stdout_reader = proc.clone_stdout().expect("clone_stdout");
    let reader_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_reader.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });

    let exit_code = proc
        .wait_for_exit(25_000)
        .expect("wait_for_exit")
        .expect("process must exit before timeout");
    drop(proc);
    let conpty_output = reader_handle.join().expect("join stdout reader");
    let probe_text = std::fs::read_to_string(&probe_file).expect("probe.txt written by grandchild");

    // Verify host loopback listener observed zero incoming connections.
    let accept_err = loopback_listener
        .accept()
        .expect_err("host loopback listener must not receive a connection from PSEC grandchild");
    assert_eq!(accept_err.kind(), std::io::ErrorKind::WouldBlock);

    session.shutdown().expect("clean session shutdown");
    drop(loopback_listener);

    assert_eq!(exit_code, 0, "conpty output:\n{conpty_output}\nprobe:\n{probe_text}");
    assert!(
        !conpty_output.is_empty(),
        "ConPTY stream must carry real output"
    );
    assert!(
        probe_text.contains("CONPTY_SIZE=100x30"),
        "expected resized ConPTY 100x30, got:\n{probe_text}"
    );
    assert!(
        probe_text.contains("IS_OUT_REDIR=False"),
        "expected real TTY (not redirected pipe), got:\n{probe_text}"
    );
    assert!(
        probe_text.contains("TOKEN_LOW=True TOKEN_AGENT=True"),
        "expected Low Mandatory Level + S-1-5-32-586, got:\n{probe_text}"
    );
    assert!(probe_text.contains("WS_WRITE=ALLOWED"), "got:\n{probe_text}");
    assert!(ok_file.exists());
    assert!(probe_text.contains("GIT_WRITE=DENIED"), "got:\n{probe_text}");
    assert!(!git_pwn.exists());
    assert!(probe_text.contains("OUTSIDE_READ=DENIED"), "got:\n{probe_text}");
    assert!(probe_text.contains("NET_443=DENIED"), "got:\n{probe_text}");
    assert!(
        !probe_text.contains("LOOPBACK=ALLOWED")
            && (probe_text.contains("LOOPBACK=DENIED") || probe_text.contains("LOOPBACK=TIMEOUT")),
        "expected loopback blocked (DENIED or WFP drop TIMEOUT), got:\n{probe_text}"
    );
}

#[test]
fn wal_orphan_recovery_revokes_acl_and_deletes_agent_user() {
    if !is_available() {
        eprintln!("skipping wal_orphan_recovery: IsolationSession unavailable on this host");
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let wal = base.path().join("orphan-wal.json");
    std::fs::create_dir_all(&ws).expect("create ws");

    let session = LayeredAgentSession::create(wal.clone(), &[ws.clone()], &[])
        .expect("create LayeredAgentSession");
    let leaked_name = session.user().user_name.clone();
    // Simulate abrupt host crash bypassing Drop.
    std::mem::forget(session);

    let report = recover_orphans(&wal, true).expect("recover_orphans");
    assert_eq!(report.recovered_users, vec![leaked_name]);
    assert_eq!(report.revoked_acls, 1);
    assert!(report.warnings.is_empty(), "warnings: {:?}", report.warnings);

    // Second pass is cleanly idempotent.
    let second = recover_orphans(&wal, true).expect("second recover_orphans");
    assert!(second.recovered_users.is_empty());
}

#[test]
fn layered_preflight_issues_layered_proof_with_pty_enforced() {
    if !is_available() {
        eprintln!("skipping layered_preflight: IsolationSession unavailable on this host");
        return;
    }

    qaqh_sandbox::set_helper_path(PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec")));
    let report = qaqh_sandbox::preflight::run_blocking();
    assert_eq!(
        report.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Completed,
        "layered preflight failed: {report:?}"
    );
    assert_eq!(
        report.effective_backend,
        qaqh_sandbox::SandboxBackend::WindowsLayeredIsolationPsec,
        "expected WindowsLayeredIsolationPsec, got: {report:?}"
    );
    assert!(report.filesystem_write_enforced);
    assert!(report.pty_supported, "layered preflight must verify PTY support");

    let proof = qaqh_sandbox::preflight::enforcement_proof()
        .expect("layered preflight must issue EnforcementProof");
    assert_eq!(
        proof.backend(),
        qaqh_sandbox::SandboxBackend::WindowsLayeredIsolationPsec
    );
    assert!(proof.pty_enforced());
    assert!(proof.holds_for(qaqh_sandbox::SandboxBackend::WindowsLayeredIsolationPsec));
    assert!(proof.holds_for(qaqh_sandbox::SandboxBackend::WindowsProcessContainer));
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}
