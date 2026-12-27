//! Session-scoped Windows 11 26H2+ layered ConPTY × PSEC adapter for
//! `exec_session` (ADR-0090 M2-2 / M2-4).
//!
//! Reuses ONE `LayeredAgentSession` (`AgentUser S-1-5-32-586`) per
//! `owner_session_id` + policy-path fingerprint so interactive commands do not
//! create/delete OS accounts per invocation. Every command runs under inner PSEC
//! AppContainer isolation via Variant C (`spawn_layered_pty`), giving real
//! ConPTY + Resize + Ctrl-Close while keeping `.git`, outside paths, and
//! default network locked down.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use qaqh_config_schema::policy::{SandboxBackend, SandboxSpec};
use qaqh_sandbox::mxc::MxcRunRequest;
use qaqh_sandbox::win_iso::{
    IsoError, IsoProcessHandle, LayeredAgentSession, default_wal_path, is_available,
    spawn_layered_pty,
};

use crate::exec::mxc_support::{
    MxcEnvLayers, build_environment, collect_redactions, resolve_cwd, sandbox_argv,
};
use crate::exec::mxc_toolchain::resolve_from_host;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PoolKey {
    writable_roots: Vec<PathBuf>,
    readonly_paths: Vec<PathBuf>,
}

struct PooledAgent {
    key: PoolKey,
    agent: Arc<LayeredAgentSession>,
    // Declared after `agent` so `LayeredAgentSession::drop` revokes ACLs and
    // deletes the AgentUser BEFORE temp directories are removed.
    scratch_root: tempfile::TempDir,
    _bin_dir: tempfile::TempDir,
    helper_exe: PathBuf,
}

static POOL: OnceLock<Mutex<HashMap<String, Arc<PooledAgent>>>> = OnceLock::new();

fn pool() -> &'static Mutex<HashMap<String, Arc<PooledAgent>>> {
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether `exec_session` should route a Windows sandboxed TTY request to the
/// layered Variant C ConPTY × PSEC backend.
pub(crate) fn should_use_layered_pty(request_tty: bool, spec: &SandboxSpec) -> bool {
    request_tty
        && spec.enabled
        && matches!(
            spec.backend,
            SandboxBackend::Auto | SandboxBackend::WindowsLayeredIsolationPsec
        )
        && qaqh_sandbox::helper_exe_path().is_some()
        && is_available()
}

/// Owned handle of one Variant C layered ConPTY × PSEC execution.
pub(crate) struct IsoPtySession {
    handle: IsoProcessHandle,
    // Keep the pooled AgentUser + scratch/bin dirs alive while this child runs.
    _pooled: Arc<PooledAgent>,
    terminal: Option<qaqh_tool_pty::SessionExit>,
}

pub(crate) struct IsoSpawnedPty {
    pub(crate) session: IsoPtySession,
    pub(crate) stdin: Box<dyn Write + Send>,
    pub(crate) stdout: Box<dyn Read + Send>,
}

impl IsoPtySession {
    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<qaqh_tool_pty::SessionExit>> {
        if let Some(exit) = self.terminal.clone() {
            return Ok(Some(exit));
        }
        // Fast path on builds exposing IIsoSessionProcessPreview2::IsRunning.
        if self.handle.is_running() == Some(true) {
            return Ok(None);
        }
        // IsoSessionProcess::WaitForExit(0) blocks indefinitely; poll with 1ms.
        match self.handle.wait_for_exit(1) {
            Ok(Some(code)) => {
                let exit = qaqh_tool_pty::SessionExit { code: Some(code) };
                self.terminal = Some(exit.clone());
                Ok(Some(exit))
            }
            Ok(None) => Ok(None),
            Err(err) => Err(std::io::Error::other(err.to_string())),
        }
    }

    pub(crate) fn interrupt(&mut self) -> std::io::Result<()> {
        self.handle
            .send_ctrl_close()
            .map_err(|err| std::io::Error::other(err.to_string()))
    }

    pub(crate) fn kill_group(&mut self) -> std::io::Result<()> {
        self.handle
            .terminate()
            .map_err(|err| std::io::Error::other(err.to_string()))
    }

    pub(crate) fn close_terminal(&mut self) {
        let _ = self.handle.close_stdin();
    }
}

impl Drop for IsoPtySession {
    fn drop(&mut self) {
        if self.terminal.is_none() {
            let _ = self.handle.terminate();
            let _ = self.handle.wait_for_exit(1500);
        }
    }
}

/// Spawn an interactive Variant C ConPTY × PSEC session reusing the pooled
/// `LayeredAgentSession` for `owner_session_id`.
pub(crate) fn spawn_layered_pty_session(
    owner_session_id: &str,
    argv: &[String],
    caller_env: &[(String, String)],
    cwd: Option<&str>,
    spec: &SandboxSpec,
    cols: u16,
    rows: u16,
) -> Result<IsoSpawnedPty, String> {
    let helper_src = qaqh_sandbox::helper_exe_path()
        .ok_or_else(|| "sandbox helper executable not configured".to_owned())?;
    let toolchain = resolve_from_host();
    let mapped_argv = sandbox_argv(argv, &toolchain).map_err(|err| err.summary())?;

    let key = PoolKey {
        writable_roots: spec.writable_roots.clone(),
        readonly_paths: toolchain.readonly_paths().to_vec(),
    };
    let pooled = get_or_create_pooled(owner_session_id, &key, &helper_src)?;

    let env = build_environment(
        pooled.scratch_root.path(),
        &MxcEnvLayers {
            minimal: &[],
            overlay: &[],
            caller: caller_env,
            forced: &[],
        },
        &toolchain,
    )
    .map_err(|err| err.summary())?;
    let resolved_cwd =
        resolve_cwd(cwd, spec, pooled.scratch_root.path()).map_err(|err| err.summary())?;
    let redactions = collect_redactions(Some(caller_env), &[]);

    let req = MxcRunRequest::new(spec.clone(), mapped_argv, resolved_cwd, env)
        .with_scratch(pooled.scratch_root.path())
        .with_readonly(toolchain.readonly_paths().iter().cloned())
        .with_redactions(redactions);

    let handle = spawn_layered_pty(
        &pooled.agent,
        &pooled.helper_exe,
        pooled.scratch_root.path(),
        req,
        cols,
        rows,
    )
    .map_err(|err: IsoError| err.to_string())?;

    let stdin = handle.clone_stdin().map_err(|err| err.to_string())?;
    let stdout = handle.clone_stdout().map_err(|err| err.to_string())?;
    Ok(IsoSpawnedPty {
        session: IsoPtySession {
            handle,
            _pooled: pooled,
            terminal: None,
        },
        stdin,
        stdout,
    })
}

fn get_or_create_pooled(
    owner_session_id: &str,
    key: &PoolKey,
    helper_src: &std::path::Path,
) -> Result<Arc<PooledAgent>, String> {
    let mut guard = pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = guard.get(owner_session_id)
        && existing.key == *key
    {
        return Ok(Arc::clone(existing));
    }
    // Drop previous AgentUser session on spec change (never widen in place).
    guard.remove(owner_session_id);

    let scratch_root = tempfile::Builder::new()
        .prefix("qaqh-iso-scratch-")
        .tempdir()
        .map_err(|err| format!("create layered session scratch dir: {err}"))?;
    let bin_dir = tempfile::Builder::new()
        .prefix("qaqh-iso-bin-")
        .tempdir()
        .map_err(|err| format!("create layered session bin dir: {err}"))?;
    let helper_exe = bin_dir.path().join("qaqh-sandbox-exec.exe");
    std::fs::copy(helper_src, &helper_exe)
        .map_err(|err| format!("stage layered sandbox helper binary: {err}"))?;

    let mut writable = key.writable_roots.clone();
    writable.push(scratch_root.path().to_path_buf());
    // Machine-wide directories (`Program Files`, `Program Files (x86)`, `Windows`)
    // are already readable by AgentUser and cannot be `WRITE_DAC`'d without UAC;
    // only user-owned toolchain paths + our staged `bin_dir` need host NTFS ACEs.
    // All toolchain paths still flow into inner PSEC `fs_read_only`.
    let mut readonly: Vec<PathBuf> = key
        .readonly_paths
        .iter()
        .filter(|path| needs_host_ntfs_acl(path))
        .cloned()
        .collect();
    readonly.push(bin_dir.path().to_path_buf());

    let agent = LayeredAgentSession::create(default_wal_path(), &writable, &readonly)
        .map_err(|err| format!("create LayeredAgentSession: {err}"))?;

    let pooled = Arc::new(PooledAgent {
        key: key.clone(),
        agent: Arc::new(agent),
        scratch_root,
        _bin_dir: bin_dir,
        helper_exe,
    });
    guard.insert(owner_session_id.to_owned(), Arc::clone(&pooled));
    Ok(pooled)
}

/// Machine-wide system roots are already readable by `AgentUser` and require
/// administrator privileges for `WRITE_DAC`. Massive per-user package/toolchain
/// caches (`.cargo\registry`, `.cargo\git`, `.rustup\toolchains`, often >100k
/// files) are also excluded from per-session recursive `SetSecurityInfo` to
/// avoid minute-long NTFS ACE propagation stalls; they remain in inner PSEC
/// `fs_read_only` for users who place them on shared/system-readable paths.
fn needs_host_ntfs_acl(path: &std::path::Path) -> bool {
    let norm = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot", "ProgramData"] {
        if let Ok(base) = std::env::var(env_key) {
            let base_norm = base
                .trim_end_matches(['\\', '/'])
                .replace('/', "\\")
                .to_ascii_lowercase();
            if !base_norm.is_empty()
                && (norm == base_norm || norm.starts_with(&format!("{base_norm}\\")))
            {
                return false;
            }
        }
    }
    for heavy_suffix in [
        r"\.cargo\registry",
        r"\.cargo\git",
        r"\.rustup\toolchains",
        r"\.rustup\update-hashes",
    ] {
        if norm.ends_with(heavy_suffix) || norm.contains(&format!("{heavy_suffix}\\")) {
            return false;
        }
    }
    true
}

/// Evict and tear down any pooled `LayeredAgentSession` for `owner_session_id`.
pub fn evict_session(owner_session_id: &str) {
    if let Some(p) = POOL.get()
        && let Ok(mut guard) = p.lock()
    {
        guard.remove(owner_session_id);
    }
}

/// Tear down all pooled `LayeredAgentSession` instances on graceful daemon shutdown.
pub fn evict_all() {
    if let Some(p) = POOL.get()
        && let Ok(mut guard) = p.lock()
    {
        guard.clear();
    }
}
