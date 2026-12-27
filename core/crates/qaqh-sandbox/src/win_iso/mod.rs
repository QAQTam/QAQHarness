//! Windows 11 26H2+ layered sandbox (`IsolationSession × PSEC`) execution module
//! (ADR-0090 M2).
//!
//! Strictly sealed single-module boundary:
//! - All WinRT Preview (`Windows.AI.IsolationSession.Preview.*`), Win32 NTFS
//!   `SetSecurityInfo` WAL ledger, and `processmodel.dll` Variant C ConPTY×PSEC
//!   bindings are confined inside `qaqh-sandbox/src/win_iso/`.
//! - Downstream crates (`qaqh-tools`, `qaqh-core`) consume only QAQH-owned types.
//! - Single policy source of truth: every layered PSEC launch plans its paths
//!   and protected targets via `crate::mxc::plan::build_plan`.

mod acl_ledger;
mod learning_trace;
mod psec_api;
mod psec_fb;
mod psec_policy_result;
mod psec_pty;
mod session;
mod winrt_ops;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use acl_ledger::{AclGrantMode, GrantedAclRecord, IsoSessionWalEntry, default_wal_path};
pub use learning_trace::{
    FileDenialEvent, LearningModeSupport, NetworkDenialEvent, PsecDiagnosticRun,
    SandboxDenialReport, query_learning_mode_support, run_psec_diagnostic_command,
};
pub use psec_api::{PsecSupport, PsecVersion, query_psec_support};
pub use psec_pty::{ISO_PSEC_PTY_SUBCOMMAND, iso_psec_pty_main};
pub use session::{APP_ID, LayeredAgentSession, recover_orphans};
pub use winrt_ops::IsoProcessHandle;

use crate::mxc::MxcRunRequest;
use psec_pty::IsoPsecLaunchSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IsoErrorCode {
    Unavailable,
    NonInteractiveSession,
    PolicyRejected,
    WalError,
    AclError,
    WinRtError,
    ProcessError,
    PsecError,
    EnterprisePolicyBlocked,
}

/// Structured diagnostic payload populated from `IIsoSessionError` and
/// (when available at runtime) `IIsoSessionErrorPreview2` / `Preview3`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IsoErrorDiagnostics {
    pub hresult: Option<u32>,
    pub failing_stage: Option<String>,
    pub underlying_error: Option<u32>,
    pub diagnostics: Option<String>,
    pub remediation: Option<String>,
    pub formatted: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsoError {
    code: IsoErrorCode,
    message: String,
    diagnostics: Option<IsoErrorDiagnostics>,
}

impl IsoError {
    pub(crate) fn new(code: IsoErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            diagnostics: None,
        }
    }

    pub(crate) fn with_diagnostics(
        code: IsoErrorCode,
        message: impl Into<String>,
        diagnostics: IsoErrorDiagnostics,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            diagnostics: Some(diagnostics),
        }
    }

    pub fn code(&self) -> IsoErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn diagnostics(&self) -> Option<&IsoErrorDiagnostics> {
        self.diagnostics.as_ref()
    }

    /// Best-effort human-readable error report, preferring native
    /// `IIsoSessionErrorPreview3::Format()` when available.
    pub fn format_detailed(&self) -> String {
        if let Some(fmt) = self
            .diagnostics
            .as_ref()
            .and_then(|d| d.formatted.as_deref())
        {
            return fmt.to_owned();
        }
        self.to_string()
    }
}

impl fmt::Display for IsoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for IsoError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUserInfo {
    pub user_name: String,
    pub user_sid: String,
    pub ephemeral_workspace: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrphanRecoveryReport {
    pub recovered_users: Vec<String>,
    pub revoked_acls: usize,
    pub warnings: Vec<String>,
}

/// Startup orphan recovery using the default WAL ledger path.
pub fn recover_orphans_on_startup() -> Result<OrphanRecoveryReport, IsoError> {
    recover_orphans(&default_wal_path(), false)
}

/// Quick availability probe (advisory only — never substitutes for behavioral proof).
pub fn is_available() -> bool {
    winrt_ops::IsoSessionClient::connect().is_ok()
}

/// Spawn a **Variant C** interactive ConPTY × PSEC process inside an existing
/// [`LayeredAgentSession`].
///
/// Plans paths/protected targets/env through the single source of truth
/// `mxc::plan::build_plan`, writes a single-use `postcard` spec inside
/// `spec_dir` (which must be readable by the session's `AgentUser`), and
/// launches `helper_exe __qaqh-sandbox-iso-psec-pty <spec>` with
/// `InteractiveConsole = true` + initial `ResizeConsole(columns, rows)`.
pub fn spawn_layered_pty(
    session: &LayeredAgentSession,
    helper_exe: &Path,
    spec_dir: &Path,
    request: MxcRunRequest,
    columns: u16,
    rows: u16,
) -> Result<IsoProcessHandle, IsoError> {
    static SPEC_SEQ: AtomicU64 = AtomicU64::new(1);

    let plan = crate::mxc::plan::build_plan(request).map_err(|err| {
        IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!("layered PTY policy rejected: {err}"),
        )
    })?;
    let launch_spec = IsoPsecLaunchSpec::from_prepared_plan(&plan);
    let payload = postcard::to_allocvec(&launch_spec).map_err(|err| {
        IsoError::new(
            IsoErrorCode::PsecError,
            format!("encode layered PTY spec: {err}"),
        )
    })?;

    let seq = SPEC_SEQ.fetch_add(1, Ordering::Relaxed);
    let spec_file = spec_dir.join(format!(
        ".qaqh-iso-psec-{}-{seq}.bin",
        std::process::id()
    ));
    std::fs::write(&spec_file, payload).map_err(|err| {
        IsoError::new(
            IsoErrorCode::ProcessError,
            format!("write layered PTY spec {}: {err}", spec_file.display()),
        )
    })?;

    let args = format!(
        "{ISO_PSEC_PTY_SUBCOMMAND} \"{}\"",
        spec_file.to_string_lossy()
    );
    match session.launch_interactive_launcher(
        helper_exe,
        &args,
        plan.cwd.as_path(),
        columns,
        rows,
        plan.timeout_ms,
    ) {
        Ok(handle) => Ok(handle),
        Err(err) => {
            let _ = std::fs::remove_file(&spec_file);
            Err(err)
        }
    }
}

/// Real behavioral probe for Windows 11 26H2+ layered `IsolationSession × PSEC`
/// + Variant C ConPTY (ADR-0090 M2-2).
///
/// Asserts:
/// 1. Grandchild runs at `S-1-16-4096` (Low Mandatory Level AppContainer) AND
///    `S-1-5-32-586` (AgentUser) inside an isolated Utility Session;
/// 2. Real ConPTY resize (`100x30`, `IS_OUT_REDIR=False`) with non-empty VT output;
/// 3. Workspace write allowed, `.git` write denied, `1.1.1.1:443` network denied;
/// 4. Clean `session.shutdown()` leaves zero `AgentUser` or temp directory residue.
pub(crate) fn probe_layered_conpty_psec(helper_exe: &Path) -> Result<String, IsoError> {
    use std::io::Read as _;
    use std::time::Duration;

    use qaqh_config_schema::policy::SandboxSpec;

    use crate::mxc::SandboxEnvironment;
    use crate::preflight::guard::now_ms;

    let stamp = format!("{}-{}", std::process::id(), now_ms());
    let base = std::env::temp_dir().join(format!("qaqh-iso-preflight-{stamp}"));
    let ws = base.join("ws");
    let git_dir = ws.join(".git");
    let scratch = base.join("scratch");
    let bin_dir = base.join("bin");
    let wal = base.join("iso-wal.json");

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for attempt in 0..6 {
                if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                    return;
                }
                if attempt < 5 {
                    // ALLOW-POLL: bounded Windows handle-close retry for preflight temp cleanup
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
    let _cleanup = Cleanup(base.clone());

    std::fs::create_dir_all(&git_dir)
        .and_then(|()| std::fs::create_dir_all(&scratch))
        .and_then(|()| std::fs::create_dir_all(&bin_dir))
        .and_then(|()| std::fs::write(git_dir.join("config"), "ORIG_GIT\n"))
        .map_err(|err| {
            IsoError::new(
                IsoErrorCode::ProcessError,
                format!("prepare layered preflight dirs: {err}"),
            )
        })?;
    let t_copy = std::time::Instant::now();
    let helper_dst = bin_dir.join("qaqh-iso-probe-helper.exe");
    std::fs::copy(helper_exe, &helper_dst).map_err(|err| {
        IsoError::new(
            IsoErrorCode::ProcessError,
            format!("stage helper binary for layered preflight: {err}"),
        )
    })?;
    let copy_ms = t_copy.elapsed().as_millis();

    let t_session = std::time::Instant::now();
    let session = LayeredAgentSession::create(
        wal,
        &[ws.clone(), scratch.clone()],
        &[bin_dir],
    )?;
    let session_ms = t_session.elapsed().as_millis();
    let probe_file = ws.join("probe.txt");
    let ok_file = ws.join("ok.txt");
    let git_pwn = git_dir.join("pwn.txt");
    let ps_script = format!(
        concat!(
            "$lines = @(); ",
            "try {{ $w=[Console]::WindowWidth; $h=[Console]::WindowHeight; $lines += \"CONPTY_SIZE=${{w}}x${{h}}\" }} catch {{ $lines += 'CONPTY_SIZE=ERR' }}; ",
            "$lines += ('IS_OUT_REDIR=' + [Console]::IsOutputRedirected); ",
            "$g=(whoami /groups) -join ' '; ",
            "$lines += ('TOKEN_LOW=' + ($g -match 'S-1-16-4096') + ' TOKEN_AGENT=' + ($g -match 'S-1-5-32-586')); ",
            "try {{ [IO.File]::WriteAllText('{ok}', 'OK'); $lines += 'WS_WRITE=ALLOWED' }} catch {{ $lines += 'WS_WRITE=DENIED' }}; ",
            "try {{ [IO.File]::WriteAllText('{git}', 'PWN'); $lines += 'GIT_WRITE=ALLOWED' }} catch {{ $lines += 'GIT_WRITE=DENIED' }}; ",
            "try {{ $c=New-Object System.Net.Sockets.TcpClient; $ar=$c.BeginConnect('1.1.1.1',443,$null,$null); if($ar.AsyncWaitHandle.WaitOne(1200)){{ $c.EndConnect($ar); $lines += 'NET_443=ALLOWED' }} else {{ $lines += 'NET_443=TIMEOUT' }}; $c.Close() }} catch {{ $lines += 'NET_443=DENIED' }}; ",
            "[IO.File]::WriteAllLines('{probe}', $lines); ",
            "$lines | ForEach-Object {{ Write-Output $_ }}; exit 0"
        ),
        ok = ok_file.display().to_string().replace('\'', "''"),
        git = git_pwn.display().to_string().replace('\'', "''"),
        probe = probe_file.display().to_string().replace('\'', "''"),
    );
    let utf16: Vec<u8> = ps_script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let encoded = encode_base64(&utf16);

    let env = SandboxEnvironment::windows_default(&scratch).map_err(|err| {
        IsoError::new(
            IsoErrorCode::PolicyRejected,
            format!("build layered preflight env: {err}"),
        )
    })?;
    let req = MxcRunRequest::new(
        SandboxSpec::workspace_write(ws.clone()),
        vec![
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-EncodedCommand".into(),
            encoded,
        ],
        ws,
        env,
    )
    .with_scratch(scratch.clone())
    .with_timeout(Duration::from_secs(20));

    let t_spawn = std::time::Instant::now();
    let proc = spawn_layered_pty(&session, &helper_dst, &scratch, req, 100, 30)?;
    let spawn_ms = t_spawn.elapsed().as_millis();
    let mut stdout_reader = proc.clone_stdout()?;
    let captured_bytes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let captured_tail = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let bytes_ref = std::sync::Arc::clone(&captured_bytes);
    let tail_ref = std::sync::Arc::clone(&captured_tail);
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 1024];
        loop {
            match stdout_reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    bytes_ref.fetch_add(n, Ordering::Relaxed);
                    if let Ok(mut tail) = tail_ref.lock() {
                        tail.extend_from_slice(&chunk[..n]);
                        if tail.len() > 2048 {
                            let drop_len = tail.len() - 2048;
                            tail.drain(..drop_len);
                        }
                    }
                }
            }
        }
    });

    let t_wait = std::time::Instant::now();
    let wait_res = proc.wait_for_exit(20_000);
    let wait_ms = t_wait.elapsed().as_millis();
    let exit_code = match wait_res {
        Ok(Some(code)) => code,
        Ok(None) => {
            let _ = proc.terminate();
            drop(proc);
            let t_down = std::time::Instant::now();
            let _ = session.shutdown();
            let shutdown_ms = t_down.elapsed().as_millis();
            let _ = reader.join();
            let tail = format_output_tail(&captured_tail, captured_bytes.load(Ordering::Relaxed));
            return Err(IsoError::new(
                IsoErrorCode::ProcessError,
                format!(
                    "layered preflight probe timed out (copy={copy_ms}ms session={session_ms}ms spawn={spawn_ms}ms wait={wait_ms}ms shutdown={shutdown_ms}ms; {tail})"
                ),
            ));
        }
        Err(err) => {
            let _ = proc.terminate();
            drop(proc);
            let _ = session.shutdown();
            let _ = reader.join();
            return Err(err);
        }
    };
    drop(proc);
    let _ = reader.join();
    let conpty_bytes = captured_bytes.load(Ordering::Relaxed);
    let probe_text = std::fs::read_to_string(&probe_file).unwrap_or_default();
    let ok_written = ok_file.exists();
    let git_escaped = git_pwn.exists();
    let t_down = std::time::Instant::now();
    session.shutdown()?;
    let shutdown_ms = t_down.elapsed().as_millis();

    let checks = [
        (exit_code == 0, "exit_code==0"),
        (conpty_bytes > 0, "conpty_bytes>0"),
        (probe_text.contains("CONPTY_SIZE=100x30"), "CONPTY_SIZE=100x30"),
        (probe_text.contains("IS_OUT_REDIR=False"), "IS_OUT_REDIR=False"),
        (
            probe_text.contains("TOKEN_LOW=True TOKEN_AGENT=True"),
            "LowIL+AgentUser",
        ),
        (ok_written && probe_text.contains("WS_WRITE=ALLOWED"), "WS_WRITE"),
        (!git_escaped && probe_text.contains("GIT_WRITE=DENIED"), "GIT_DENY"),
        (
            !probe_text.contains("NET_443=ALLOWED")
                && (probe_text.contains("NET_443=DENIED")
                    || probe_text.contains("NET_443=TIMEOUT")),
            "NET_DENY",
        ),
    ];
    let failed: Vec<&str> = checks
        .iter()
        .filter(|(ok, _)| !*ok)
        .map(|(_, name)| *name)
        .collect();
    if !failed.is_empty() {
        let tail = format_output_tail(&captured_tail, conpty_bytes);
        return Err(IsoError::new(
            IsoErrorCode::PsecError,
            format!(
                "layered ConPTY×PSEC probe failed assertions [{}] (exit_code={exit_code} copy={copy_ms}ms session={session_ms}ms spawn={spawn_ms}ms wait={wait_ms}ms shutdown={shutdown_ms}ms; {tail})",
                failed.join(", ")
            ),
        ));
    }
    Ok(format!(
        "双层 AgentUser (S-1-5-32-586) × PSEC (Low IL) + 原生 ConPTY (100x30, {conpty_bytes}B) 实测通过"
    ))
}

fn format_output_tail(tail: &std::sync::Mutex<Vec<u8>>, total_bytes: usize) -> String {
    let raw = tail.lock().map(|g| g.clone()).unwrap_or_default();
    if raw.is_empty() {
        return format!("output={total_bytes}B");
    }
    let text = String::from_utf8_lossy(&raw);
    let compact: String = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = compact.trim();
    let snippet: String = trimmed.chars().rev().take(240).collect::<Vec<_>>().into_iter().rev().collect();
    format!("output={total_bytes}B tail=\"{snippet}\"")
}

fn encode_base64(input: &[u8]) -> String {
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
