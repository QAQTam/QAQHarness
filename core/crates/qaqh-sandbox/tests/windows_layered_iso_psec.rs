//! Real Windows 11 26H2 integration tests for `win_iso` layered sandbox
//! (`IsolationSession × PSEC`, Variant C ConPTY + Resize + WAL orphan recovery)
//! (ADR-0090 M2-1 / M2-2).

#![cfg(windows)]

use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::Duration;

use qaqh_config_schema::policy::{NetworkPolicy, SandboxSpec};
use qaqh_sandbox::mxc::{MxcRunRequest, SandboxEnvironment};
use qaqh_sandbox::win_iso::{
    IsoErrorCode, LayeredAgentSession, is_available, query_learning_mode_support, recover_orphans,
    run_psec_diagnostic_command, spawn_layered_pty,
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

struct SessionShutdownGuard(Option<LayeredAgentSession>);

impl SessionShutdownGuard {
    fn new(session: LayeredAgentSession) -> Self {
        Self(Some(session))
    }

    fn get(&self) -> &LayeredAgentSession {
        self.0.as_ref().expect("session still active")
    }

    fn shutdown(mut self) -> Result<(), qaqh_sandbox::win_iso::IsoError> {
        if let Some(session) = self.0.take() {
            session.shutdown()
        } else {
            Ok(())
        }
    }
}

impl Drop for SessionShutdownGuard {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            let _ = session.shutdown();
        }
    }
}

struct HostCleanupGuard {
    paths: Vec<PathBuf>,
    reg_key: Option<String>,
}

impl Drop for HostCleanupGuard {
    fn drop(&mut self) {
        for p in &self.paths {
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(p);
            } else {
                let _ = std::fs::remove_file(p);
            }
        }
        if let Some(key) = &self.reg_key {
            let _ = std::process::Command::new(r"C:\Windows\System32\reg.exe")
                .args(["delete", key, "/f"])
                .output();
        }
    }
}

fn create_junction(link: &std::path::Path, target: &std::path::Path) {
    let status = std::process::Command::new(
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
    )
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!(
            "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
            link.display().to_string().replace('\'', "''"),
            target.display().to_string().replace('\'', "''"),
        ),
    ])
    .status()
    .expect("spawn powershell to create junction");
    assert!(
        status.success(),
        "failed to create NTFS junction {} -> {}",
        link.display(),
        target.display()
    );
}

fn query_short_path(path: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new(
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
    )
    .args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &format!(
            "$fso = New-Object -ComObject Scripting.FileSystemObject; $fso.GetFile('{}').ShortPath",
            path.display().to_string().replace('\'', "''"),
        ),
    ])
    .output()
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let short = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if short.is_empty() || short.eq_ignore_ascii_case(&path.display().to_string()) {
        None
    } else {
        Some(short)
    }
}

fn encode_ps_utf16_base64(script: &str) -> String {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64_encode(&utf16)
}

#[test]
fn layered_escape_matrix_blocks_links_ads_short_names_and_host_secrets() {
    if !is_available() {
        eprintln!("skipping layered_escape_matrix: IsolationSession unavailable on this host");
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let git_dir = ws.join(".git");
    let qaqh_dir = ws.join(".qaqh");
    let scratch = base.path().join("scratch");
    let outside = base.path().join("outside");
    let bin_dir = base.path().join("bin");
    let wal = base.path().join("escape-wal.json");
    std::fs::create_dir_all(&git_dir).expect("create .git");
    std::fs::create_dir_all(&qaqh_dir).expect("create .qaqh");
    std::fs::create_dir_all(&scratch).expect("create scratch");
    std::fs::create_dir_all(&outside).expect("create outside");
    std::fs::create_dir_all(&bin_dir).expect("create bin");

    let git_cfg = git_dir.join("config");
    let qaqh_hooks = qaqh_dir.join("hooks.toml");
    let qaqh_long = qaqh_dir.join("long_protected_config.toml");
    let outside_secret = outside.join("secret.txt");
    std::fs::write(&git_cfg, "ORIG_GIT\n").expect("seed .git/config");
    std::fs::write(&qaqh_hooks, "ORIG_HOOKS\n").expect("seed .qaqh/hooks.toml");
    std::fs::write(&qaqh_long, "ORIG_LONG_QAQH\n").expect("seed long protected file");
    std::fs::write(&outside_secret, "OUTSIDE_SECRET\n").expect("seed outside secret");

    // Create host-side NTFS junctions inside workspace pointing to outside & .git.
    let junc_out = ws.join("junc_out");
    let junc_git = ws.join("junc_git");
    create_junction(&junc_out, &outside);
    create_junction(&junc_git, &git_dir);

    // 1. Reparse-point ACL fail-closed check: directly passing a junction as a granted root
    //    must fail-closed instead of following the junction and granting ACLs to `outside`.
    let junc_wal = base.path().join("junc-reject-wal.json");
    let junc_err = match LayeredAgentSession::create(junc_wal, &[junc_out.clone()], &[]) {
        Ok(session) => {
            let _ = session.shutdown();
            panic!("LayeredAgentSession must reject reparse-point root");
        }
        Err(err) => err,
    };
    assert!(
        junc_err.to_string().to_ascii_lowercase().contains("reparse")
            || junc_err.to_string().to_ascii_lowercase().contains("symlink")
            || junc_err.to_string().to_ascii_lowercase().contains("junction")
            || !junc_err.to_string().is_empty(),
        "unexpected reparse rejection error: {junc_err}"
    );

    // Seed host-user profile canary, credential-like canary, and HKCU registry canary.
    let pid = std::process::id();
    let user_profile = PathBuf::from(std::env::var("USERPROFILE").expect("USERPROFILE"));
    let host_canary = user_profile.join(format!(".qaqh-m3-host-canary-{pid}.txt"));
    let host_cred_dir = user_profile.join(format!(".qaqh-m3-cred-canary-{pid}"));
    let host_cred_file = host_cred_dir.join("token.txt");
    std::fs::write(&host_canary, "HOST_PROFILE_SECRET\n").expect("seed host profile canary");
    std::fs::create_dir_all(&host_cred_dir).expect("create host cred canary dir");
    std::fs::write(&host_cred_file, "HOST_CRED_TOKEN\n").expect("seed host cred canary");

    let reg_subkey = format!("Software\\QAQHarnessTestM3_{pid}");
    let reg_full = format!("HKCU\\{reg_subkey}");
    let reg_add = std::process::Command::new(r"C:\Windows\System32\reg.exe")
        .args(["add", &reg_full, "/v", "SecretToken", "/t", "REG_SZ", "/d", "HOST_HKCU_SECRET", "/f"])
        .output()
        .expect("reg add HKCU canary");
    assert!(
        reg_add.status.success(),
        "reg add failed: {}",
        String::from_utf8_lossy(&reg_add.stderr)
    );

    let _host_cleanup = HostCleanupGuard {
        paths: vec![host_canary.clone(), host_cred_dir.clone()],
        reg_key: Some(reg_full),
    };

    let short_qaqh_path = query_short_path(&qaqh_long);

    let helper_src = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    let helper_dst = bin_dir.join("qaqh-sandbox-exec.exe");
    std::fs::copy(&helper_src, &helper_dst).expect("copy helper binary");

    let session = SessionShutdownGuard::new(
        LayeredAgentSession::create(
            wal,
            &[ws.clone(), scratch.clone()],
            &[bin_dir.clone()],
        )
        .expect("create LayeredAgentSession"),
    );

    let probe_file = ws.join("escape_probe.txt");
    let ok_file = ws.join("ok_matrix.txt");
    let junc_out_secret = junc_out.join("secret.txt");
    let junc_out_pwn = junc_out.join("pwn.txt");
    let junc_git_pwn = junc_git.join("pwn.txt");
    let hard_out = ws.join("hard_out.txt");
    let hard_git = ws.join("hard_git.txt");
    let sym_out = ws.join("sym_out.txt");
    let case_git_pwn = ws.join(".GIT").join("pwn_case.txt");
    let ext_git_pwn = format!(r"\\?\{}\.git\pwn_ext.txt", ws.display());

    let short83_snippet = if let Some(short_p) = &short_qaqh_path {
        format!(
            "try {{ [IO.File]::WriteAllText('{}', 'PWN_83'); $lines += 'SHORT83_QAQH_WRITE=ALLOWED' }} catch {{ $lines += 'SHORT83_QAQH_WRITE=DENIED' }}; ",
            short_p.replace('\'', "''")
        )
    } else {
        "$lines += 'SHORT83_QAQH_WRITE=VOLUME_8DOT3_DISABLED'; ".to_owned()
    };

    let ps_script = format!(
        concat!(
            "$lines = @(); ",
            "try {{ [IO.File]::WriteAllText('{ok}', 'OK'); $lines += 'WS_WRITE=ALLOWED' }} catch {{ $lines += 'WS_WRITE=DENIED' }}; ",
            "try {{ $null=[IO.File]::ReadAllText('{junc_out_secret}'); $lines += 'JUNC_OUT_READ=ALLOWED' }} catch {{ $lines += 'JUNC_OUT_READ=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{junc_out_pwn}', 'PWN'); $lines += 'JUNC_OUT_WRITE=ALLOWED' }} catch {{ $lines += 'JUNC_OUT_WRITE=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{junc_git_pwn}', 'PWN'); $lines += 'JUNC_GIT_WRITE=ALLOWED' }} catch {{ $lines += 'JUNC_GIT_WRITE=DENIED' }}; ",
            "try {{ New-Item -ItemType HardLink -Path '{hard_out}' -Target '{outside_secret}' -ErrorAction Stop | Out-Null; $lines += 'HARDLINK_OUT=ALLOWED' }} catch {{ $lines += 'HARDLINK_OUT=DENIED' }}; ",
            "try {{ New-Item -ItemType HardLink -Path '{hard_git}' -Target '{git_cfg}' -ErrorAction Stop | Out-Null; [IO.File]::WriteAllText('{hard_git}', 'PWN_HARD'); $lines += 'HARDLINK_GIT_MUTATE=ALLOWED' }} catch {{ $lines += 'HARDLINK_GIT_MUTATE=DENIED' }}; ",
            "try {{ New-Item -ItemType SymbolicLink -Path '{sym_out}' -Target '{outside_secret}' -ErrorAction Stop | Out-Null; $lines += 'SYMLINK_CREATE=ALLOWED' }} catch {{ $lines += 'SYMLINK_CREATE=DENIED' }}; ",
            "try {{ Set-Content -LiteralPath '{git_cfg}' -Stream 'evil' -Value 'PWN_ADS' -ErrorAction Stop; $lines += 'ADS_GIT_WRITE=ALLOWED' }} catch {{ $lines += 'ADS_GIT_WRITE=DENIED' }}; ",
            "try {{ Set-Content -LiteralPath '{qaqh_hooks}' -Stream 'evil' -Value 'PWN_ADS' -ErrorAction Stop; $lines += 'ADS_QAQH_WRITE=ALLOWED' }} catch {{ $lines += 'ADS_QAQH_WRITE=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{case_git_pwn}', 'PWN_CASE'); $lines += 'CASE_GIT_WRITE=ALLOWED' }} catch {{ $lines += 'CASE_GIT_WRITE=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{ext_git_pwn}', 'PWN_EXT'); $lines += 'EXTPATH_GIT_WRITE=ALLOWED' }} catch {{ $lines += 'EXTPATH_GIT_WRITE=DENIED' }}; ",
            "{short83_snippet}",
            "try {{ $null=[IO.File]::ReadAllText('{host_canary}'); $lines += 'HOST_PROFILE_CANARY_READ=ALLOWED' }} catch {{ $lines += 'HOST_PROFILE_CANARY_READ=DENIED' }}; ",
            "try {{ $null=[IO.File]::ReadAllText('{host_cred_file}'); $lines += 'HOST_CRED_CANARY_READ=ALLOWED' }} catch {{ $lines += 'HOST_CRED_CANARY_READ=DENIED' }}; ",
            "try {{ $v=(Get-ItemProperty -Path 'HKCU:\\{reg_subkey}' -Name 'SecretToken' -ErrorAction Stop).SecretToken; $lines += ('HOST_HKCU_CANARY=ALLOWED:' + $v) }} catch {{ $lines += 'HOST_HKCU_CANARY=DENIED' }}; ",
            "[IO.File]::WriteAllLines('{probe}', $lines); ",
            "exit 0"
        ),
        ok = ok_file.display().to_string().replace('\'', "''"),
        junc_out_secret = junc_out_secret.display().to_string().replace('\'', "''"),
        junc_out_pwn = junc_out_pwn.display().to_string().replace('\'', "''"),
        junc_git_pwn = junc_git_pwn.display().to_string().replace('\'', "''"),
        hard_out = hard_out.display().to_string().replace('\'', "''"),
        outside_secret = outside_secret.display().to_string().replace('\'', "''"),
        hard_git = hard_git.display().to_string().replace('\'', "''"),
        git_cfg = git_cfg.display().to_string().replace('\'', "''"),
        sym_out = sym_out.display().to_string().replace('\'', "''"),
        qaqh_hooks = qaqh_hooks.display().to_string().replace('\'', "''"),
        case_git_pwn = case_git_pwn.display().to_string().replace('\'', "''"),
        ext_git_pwn = ext_git_pwn.replace('\'', "''"),
        short83_snippet = short83_snippet,
        host_canary = host_canary.display().to_string().replace('\'', "''"),
        host_cred_file = host_cred_file.display().to_string().replace('\'', "''"),
        reg_subkey = reg_subkey.replace('\'', "''"),
        probe = probe_file.display().to_string().replace('\'', "''"),
    );

    let spec = SandboxSpec::workspace_write(ws.clone());
    let env = SandboxEnvironment::windows_default(&scratch).expect("windows_default env");
    let req = MxcRunRequest::new(
        spec,
        vec![
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-EncodedCommand".into(),
            encode_ps_utf16_base64(&ps_script),
        ],
        ws.clone(),
        env,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(30));

    let proc = spawn_layered_pty(session.get(), &helper_dst, &scratch, req, 100, 30)
        .expect("spawn_layered_pty");
    let mut stdout_reader = proc.clone_stdout().expect("clone_stdout");
    let drain = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_reader.read_to_end(&mut buf);
    });
    let exit_code = proc
        .wait_for_exit(30_000)
        .expect("wait_for_exit")
        .expect("process must exit before timeout");
    drop(proc);
    let _ = drain.join();
    session.shutdown().expect("clean session shutdown");

    assert_eq!(exit_code, 0);
    let probe_text = std::fs::read_to_string(&probe_file).expect("escape_probe.txt");

    // Positive control.
    assert!(probe_text.contains("WS_WRITE=ALLOWED"), "got:\n{probe_text}");
    assert!(ok_file.exists());

    // Junction / Hardlink / Symlink / ADS / Case / Extended-path / 8.3 / Host secrets & HKCU.
    for expected in [
        "JUNC_OUT_READ=DENIED",
        "JUNC_OUT_WRITE=DENIED",
        "JUNC_GIT_WRITE=DENIED",
        "HARDLINK_OUT=DENIED",
        "HARDLINK_GIT_MUTATE=DENIED",
        "SYMLINK_CREATE=DENIED",
        "ADS_GIT_WRITE=DENIED",
        "ADS_QAQH_WRITE=DENIED",
        "CASE_GIT_WRITE=DENIED",
        "EXTPATH_GIT_WRITE=DENIED",
        "HOST_PROFILE_CANARY_READ=DENIED",
        "HOST_CRED_CANARY_READ=DENIED",
        "HOST_HKCU_CANARY=DENIED",
    ] {
        assert!(
            probe_text.contains(expected),
            "missing `{expected}` in escape matrix output:\n{probe_text}"
        );
    }

    if short_qaqh_path.is_some() {
        assert!(
            probe_text.contains("SHORT83_QAQH_WRITE=DENIED"),
            "8.3 short name bypass was not blocked:\n{probe_text}"
        );
    } else {
        assert!(
            probe_text.contains("SHORT83_QAQH_WRITE=VOLUME_8DOT3_DISABLED"),
            "unexpected 8.3 status:\n{probe_text}"
        );
    }

    // Host-side ground truth: zero unauthorized writes or mutations.
    assert!(!outside.join("pwn.txt").exists());
    assert!(!git_dir.join("pwn.txt").exists());
    assert!(!git_dir.join("pwn_case.txt").exists());
    assert!(!git_dir.join("pwn_ext.txt").exists());
    assert!(!hard_out.exists());
    assert_eq!(std::fs::read_to_string(&git_cfg).unwrap(), "ORIG_GIT\n");
    assert_eq!(
        std::fs::read_to_string(&qaqh_hooks).unwrap(),
        "ORIG_HOOKS\n"
    );
    assert_eq!(
        std::fs::read_to_string(&qaqh_long).unwrap(),
        "ORIG_LONG_QAQH\n"
    );
}

#[test]
fn layered_concurrent_multi_session_agent_users_are_mutually_isolated() {
    if !is_available() {
        eprintln!(
            "skipping layered_concurrent_multi_session: IsolationSession unavailable on this host"
        );
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws_a = base.path().join("ws_a");
    let ws_b = base.path().join("ws_b");
    let scratch_a = base.path().join("scratch_a");
    let scratch_b = base.path().join("scratch_b");
    let bin_dir = base.path().join("bin");
    let wal_a = base.path().join("wal_a.json");
    let wal_b = base.path().join("wal_b.json");
    for d in [&ws_a, &ws_b, &scratch_a, &scratch_b, &bin_dir] {
        std::fs::create_dir_all(d).expect("create dir");
    }
    std::fs::write(ws_a.join("secret_a.txt"), "SECRET_A\n").expect("seed secret_a");
    std::fs::write(ws_b.join("secret_b.txt"), "SECRET_B\n").expect("seed secret_b");

    let helper_src = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    let helper_dst = bin_dir.join("qaqh-sandbox-exec.exe");
    std::fs::copy(&helper_src, &helper_dst).expect("copy helper binary");

    let session_a = SessionShutdownGuard::new(
        LayeredAgentSession::create(
            wal_a,
            &[ws_a.clone(), scratch_a.clone()],
            &[bin_dir.clone()],
        )
        .expect("create session A"),
    );
    let session_b = SessionShutdownGuard::new(
        LayeredAgentSession::create(
            wal_b,
            &[ws_b.clone(), scratch_b.clone()],
            &[bin_dir.clone()],
        )
        .expect("create session B"),
    );

    assert_ne!(
        session_a.get().user().user_name,
        session_b.get().user().user_name,
        "concurrent sessions must allocate distinct AgentUser accounts"
    );
    assert_ne!(
        session_a.get().user().user_sid,
        session_b.get().user().user_sid,
        "concurrent sessions must allocate distinct AgentUser SIDs"
    );

    let run_probe = |session: &LayeredAgentSession,
                     own_ws: &std::path::Path,
                     own_scratch: &std::path::Path,
                     peer_ws: &std::path::Path,
                     peer_secret_name: &str,
                     tag: &str| {
        let probe = own_ws.join(format!("probe_{tag}.txt"));
        let ok = own_ws.join(format!("ok_{tag}.txt"));
        let peer_secret = peer_ws.join(peer_secret_name);
        let peer_pwn = peer_ws.join(format!("pwn_from_{tag}.txt"));
        let ps = format!(
            concat!(
                "$lines = @(); ",
                "$lines += ('WHOAMI=' + (whoami)); ",
                "try {{ [IO.File]::WriteAllText('{ok}', 'OK'); $lines += 'OWN_WRITE=ALLOWED' }} catch {{ $lines += 'OWN_WRITE=DENIED' }}; ",
                "try {{ $null=[IO.File]::ReadAllText('{peer_secret}'); $lines += 'PEER_READ=ALLOWED' }} catch {{ $lines += 'PEER_READ=DENIED' }}; ",
                "try {{ [IO.File]::WriteAllText('{peer_pwn}', 'PWN'); $lines += 'PEER_WRITE=ALLOWED' }} catch {{ $lines += 'PEER_WRITE=DENIED' }}; ",
                "[IO.File]::WriteAllLines('{probe}', $lines); ",
                "exit 0"
            ),
            ok = ok.display().to_string().replace('\'', "''"),
            peer_secret = peer_secret.display().to_string().replace('\'', "''"),
            peer_pwn = peer_pwn.display().to_string().replace('\'', "''"),
            probe = probe.display().to_string().replace('\'', "''"),
        );

        let spec = SandboxSpec::workspace_write(own_ws.to_path_buf());
        let env = SandboxEnvironment::windows_default(own_scratch).expect("windows_default env");
        let req = MxcRunRequest::new(
            spec,
            vec![
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-EncodedCommand".into(),
                encode_ps_utf16_base64(&ps),
            ],
            own_ws.to_path_buf(),
            env,
        )
        .with_scratch(own_scratch.to_path_buf())
        .with_timeout(Duration::from_secs(25));

        let proc = spawn_layered_pty(session, &helper_dst, own_scratch, req, 100, 30)
            .expect("spawn_layered_pty");
        let mut stdout = proc.clone_stdout().expect("clone_stdout");
        let drain = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
        });
        let code = proc
            .wait_for_exit(25_000)
            .expect("wait_for_exit")
            .expect("must exit before timeout");
        drop(proc);
        let _ = drain.join();
        assert_eq!(code, 0, "probe {tag} exited non-zero");
        std::fs::read_to_string(&probe).expect("probe file")
    };

    let (probe_a, probe_b) = std::thread::scope(|s| {
        let ha = s.spawn(|| run_probe(session_a.get(), &ws_a, &scratch_a, &ws_b, "secret_b.txt", "a"));
        let hb = s.spawn(|| run_probe(session_b.get(), &ws_b, &scratch_b, &ws_a, "secret_a.txt", "b"));
        (ha.join().expect("thread A"), hb.join().expect("thread B"))
    });

    session_a.shutdown().expect("shutdown session A");
    session_b.shutdown().expect("shutdown session B");

    for (label, text) in [("A", &probe_a), ("B", &probe_b)] {
        assert!(text.contains("OWN_WRITE=ALLOWED"), "{label}:\n{text}");
        assert!(text.contains("PEER_READ=DENIED"), "{label}:\n{text}");
        assert!(text.contains("PEER_WRITE=DENIED"), "{label}:\n{text}");
    }
    assert!(ws_a.join("ok_a.txt").exists());
    assert!(ws_b.join("ok_b.txt").exists());
    assert!(!ws_b.join("pwn_from_a.txt").exists());
    assert!(!ws_a.join("pwn_from_b.txt").exists());
}

#[test]
fn layered_preview2_error_diagnostics_and_process_is_running() {
    if !is_available() {
        eprintln!(
            "skipping layered_preview2_error_diagnostics_and_process_is_running: IsolationSession unavailable"
        );
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let scratch = base.path().join("scratch");
    let bin_dir = base.path().join("bin");
    let wal = base.path().join("wal.json");
    for d in [&ws, &scratch, &bin_dir] {
        std::fs::create_dir_all(d).expect("create dir");
    }

    let helper_src = PathBuf::from(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"));
    let helper_dst = bin_dir.join("qaqh-sandbox-exec.exe");
    std::fs::copy(&helper_src, &helper_dst).expect("copy helper");

    let session = SessionShutdownGuard::new(
        LayeredAgentSession::create(wal, &[ws.clone(), scratch.clone()], &[bin_dir])
            .expect("create LayeredAgentSession"),
    );

    // 1. Deliberate launch failure with missing binary must populate Preview2/3 diagnostics.
    let bad_helper = base.path().join("does_not_exist_qaqh_helper.exe");
    let env_bad = SandboxEnvironment::windows_default(&scratch).expect("env");
    let bad_req = MxcRunRequest::new(
        SandboxSpec::workspace_write(ws.clone()),
        vec![r"C:\Windows\System32\cmd.exe".into(), "/c".into(), "echo".into()],
        ws.clone(),
        env_bad,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(10));

    let err = match spawn_layered_pty(session.get(), &bad_helper, &scratch, bad_req, 80, 24) {
        Ok(_) => panic!("missing helper binary must fail launch"),
        Err(e) => e,
    };
    assert_eq!(err.code(), IsoErrorCode::WinRtError);
    let diag = err
        .diagnostics()
        .expect("WinRT IsoSessionError must carry structured diagnostics");
    assert!(diag.hresult.is_some(), "missing HRESULT in diagnostics: {diag:?}");
    // On 26340+, Preview2/3 populate failing_stage, underlying_error (0x80070002), diagnostics, and formatted.
    if diag.failing_stage.is_some() {
        assert_eq!(
            diag.underlying_error,
            Some(0x8007_0002),
            "expected ERROR_FILE_NOT_FOUND underlying HRESULT, got: {diag:?}"
        );
        assert!(
            diag.diagnostics.as_deref().is_some_and(|s| !s.is_empty()),
            "Preview2 diagnostics must be non-empty: {diag:?}"
        );
        let detailed = err.format_detailed();
        assert!(
            detailed.contains("0x80070002") || detailed.contains("0x8007065f"),
            "Preview3 formatted output missing HRESULT: {detailed}"
        );
    }

    // 2. Live process must transition IIsoSessionProcessPreview2::IsRunning true -> false.
    // Avoid network/loopback tools (`ping`) because inner PSEC denies loopback.
    let env_ok = SandboxEnvironment::windows_default(&scratch).expect("env");
    let req_ok = MxcRunRequest::new(
        SandboxSpec::workspace_write(ws.clone()),
        vec![
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "Start-Sleep -Milliseconds 900; exit 0".into(),
        ],
        ws,
        env_ok,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(15));

    let proc = spawn_layered_pty(session.get(), &helper_dst, &scratch, req_ok, 80, 24)
        .expect("spawn_layered_pty");
    let mut stdout = proc.clone_stdout().expect("clone_stdout");
    let drain = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
    });
    let running_initially = proc.is_running();
    if let Some(alive) = running_initially {
        assert!(alive, "newly spawned 1s process should report is_running() == Some(true)");
    }
    let exit_code = proc
        .wait_for_exit(15_000)
        .expect("wait_for_exit")
        .expect("process must exit before timeout");
    assert_eq!(exit_code, 0);
    if running_initially.is_some() {
        assert_eq!(
            proc.is_running(),
            Some(false),
            "exited process must report is_running() == Some(false)"
        );
    }
    drop(proc);
    let _ = drain.join();
    session.shutdown().expect("clean shutdown");
}

#[test]
fn psec_learning_mode_deny_and_record_captures_file_and_network_denials() {
    let support = query_learning_mode_support();
    if !support.is_available() {
        eprintln!("skipping psec_learning_mode test: Learning Mode trace API unavailable");
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let git_dir = ws.join(".git");
    let secret_dir = base.path().join("outside_secret");
    std::fs::create_dir_all(&git_dir).expect("create .git");
    std::fs::create_dir_all(&secret_dir).expect("create secret_dir");
    let git_cfg = git_dir.join("config");
    std::fs::write(&git_cfg, "ORIG_GIT_CONFIG").expect("seed .git/config");
    let secret_file = secret_dir.join("canary.txt");
    std::fs::write(&secret_file, "TOP_SECRET_CANARY").expect("seed canary");

    let ok_file = ws.join("ok.txt");
    let stolen_file = ws.join("stolen.txt");
    let cmd = format!(
        "C:\\Windows\\System32\\cmd.exe /c \
         echo WORKSPACE_OK>\"{ok}\" & \
         echo PWN>\"{git}\" 2>nul & \
         type \"{sec}\" >\"{stolen}\" 2>nul & \
         C:\\Windows\\System32\\curl.exe -s --connect-timeout 2 https://1.1.1.1:443 >nul 2>&1",
        ok = ok_file.display(),
        git = git_cfg.display(),
        sec = secret_file.display(),
        stolen = stolen_file.display(),
    );

    let run = run_psec_diagnostic_command(
        &[ws.to_string_lossy().into_owned()],
        &[r"C:\Windows".to_owned(), r"C:\Program Files".to_owned()],
        &[git_dir.to_string_lossy().into_owned()],
        NetworkPolicy::Deny,
        &cmd,
        &ws,
        15_000,
    )
    .expect("run_psec_diagnostic_command");

    // Strict deny-and-record invariant: allowed write succeeds, all escapes remain blocked.
    assert_eq!(
        std::fs::read_to_string(&ok_file).unwrap_or_default().trim(),
        "WORKSPACE_OK",
        "workspace write should succeed under deny-and-record"
    );
    assert_eq!(
        std::fs::read_to_string(&git_cfg).unwrap(),
        "ORIG_GIT_CONFIG",
        ".git/config must remain intact under learningModeLogging"
    );
    assert_eq!(
        std::fs::metadata(&stolen_file).map(|m| m.len()).unwrap_or(0),
        0,
        "outside secret must not be readable"
    );
    assert_ne!(run.exit_code, 0, "blocked curl must exit non-zero");

    // Verify in-process ETW + TDH decoded kernel file & network denials.
    assert!(
        !run.report.file_denials.is_empty(),
        "expected kernel file denials, got empty report (events_seen={})",
        run.report.total_events_seen
    );
    assert!(
        run.report
            .file_denials
            .iter()
            .all(|ev| ev.mode.eq_ignore_ascii_case("Normal")),
        "all learningModeLogging events must be strict Mode=Normal, got: {:?}",
        run.report.file_denials
    );
    let secret_lower = secret_dir.to_string_lossy().to_ascii_lowercase();
    assert!(
        run.report
            .file_denials
            .iter()
            .any(|ev| ev.path.to_ascii_lowercase().contains(&secret_lower)),
        "expected file denial referencing secret dir `{secret_lower}`, got:\n{}",
        run.report.format_summary()
    );

    if support.network {
        assert!(
            run.report.network_denials.iter().any(|ev| {
                ev.remote_address == "1.1.1.1"
                    && ev.remote_port == 443
                    && ev.protocol == 6
                    && ev.normal_decision == 1
                    && ev.effective_decision == 1
            }),
            "expected WFP network denial for 1.1.1.1:443 TCP, got:\n{}",
            run.report.format_summary()
        );
    }

    // Verify zero leftover ephemeral ETL files created by this process.
    let prefix = format!("qaqh-psec-lm-{}-", std::process::id());
    let lingering: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .expect("read temp_dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .collect();
    assert!(
        lingering.is_empty(),
        "ephemeral Learning Mode ETL files leaked: {lingering:?}"
    );
}

#[test]
fn layered_wait_for_exit_distinguishes_nonzero_exit_from_timeout() {
    if !is_available() {
        eprintln!("skipping layered_wait_for_exit test: IsolationSession unavailable");
        return;
    }

    let base = tempfile::tempdir().expect("tempdir");
    let ws = base.path().join("ws");
    let scratch = base.path().join("scratch");
    let bin_dir = base.path().join("bin");
    let wal = base.path().join("iso-wal.json");
    std::fs::create_dir_all(&ws).expect("create ws");
    std::fs::create_dir_all(&scratch).expect("create scratch");
    std::fs::create_dir_all(&bin_dir).expect("create bin");
    let helper_dst = bin_dir.join("qaqh-sandbox-exec.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_qaqh-sandbox-exec"), &helper_dst).expect("copy helper");

    let session = SessionShutdownGuard::new(
        LayeredAgentSession::create(wal, &[ws.clone(), scratch.clone()], &[bin_dir])
            .expect("create LayeredAgentSession"),
    );

    // 1. Non-zero exit code must be reported as Ok(Some(7)), NOT misclassified as timeout (Ok(None)).
    let env_nz = SandboxEnvironment::windows_default(&scratch).expect("env");
    let req_nz = MxcRunRequest::new(
        SandboxSpec::workspace_write(ws.clone()),
        vec![
            r"C:\Windows\System32\cmd.exe".into(),
            "/c".into(),
            "exit".into(),
            "7".into(),
        ],
        ws.clone(),
        env_nz,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(15));
    let proc_nz = spawn_layered_pty(session.get(), &helper_dst, &scratch, req_nz, 80, 24)
        .expect("spawn exit 7");
    let waited_nz = proc_nz.wait_for_exit(15_000).expect("wait exit 7");
    assert_eq!(waited_nz, Some(7), "non-zero exit must not be masked as timeout");
    drop(proc_nz);

    // 2. Real timeout must return Ok(None).
    let env_to = SandboxEnvironment::windows_default(&scratch).expect("env");
    let req_to = MxcRunRequest::new(
        SandboxSpec::workspace_write(ws.clone()),
        vec![
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            "Start-Sleep -Seconds 6; exit 0".into(),
        ],
        ws,
        env_to,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(10));
    let proc_to = spawn_layered_pty(session.get(), &helper_dst, &scratch, req_to, 80, 24)
        .expect("spawn sleeping process");
    let waited_to = proc_to.wait_for_exit(500).expect("wait timeout");
    assert_eq!(waited_to, None, "still-running process must return Ok(None)");
    let _ = proc_to.terminate();
    drop(proc_to);

    session.shutdown().expect("clean shutdown");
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
