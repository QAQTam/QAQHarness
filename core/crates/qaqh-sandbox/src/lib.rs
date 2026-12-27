
#[cfg(feature = "host")]
use std::path::PathBuf;
#[cfg(feature = "host")]
use std::process::Command;

#[cfg(feature = "host")]
#[cfg(target_os = "linux")]
mod linux;

#[cfg(feature = "host")]
#[cfg(target_os = "macos")]
mod macos;

pub mod path_policy;
pub mod protected_paths;

#[cfg(all(feature = "host", windows))]
pub mod mxc;
#[cfg(all(feature = "host", windows))]
pub mod win_iso;

#[cfg(feature = "host")]
pub mod capability;
#[cfg(feature = "host")]
pub mod enforcement;
#[cfg(feature = "host")]
pub mod fs_worker;
#[cfg(feature = "host")]
pub mod preflight;
#[cfg(feature = "host")]
pub mod protocol;

#[cfg(feature = "host")]
pub use capability::{Platform, SandboxBackend, SandboxCapabilities};
#[cfg(feature = "host")]
pub use enforcement::EnforcementProof;
#[cfg(feature = "host")]
pub use protocol::SandboxRequest;
#[cfg(feature = "host")]
pub use qaqh_config_schema::policy::{NetworkPolicy, SandboxSpec};

#[cfg(feature = "host")]
pub const HELPER_SUBCOMMAND: &str = "__qaqh-sandbox-exec";

#[cfg(feature = "host")]
pub const HELPER_PTY_SUBCOMMAND: &str = "__qaqh-sandbox-exec-pty";

#[cfg(feature = "host")]
pub const HELPER_PROBE_NETWORK_SUBCOMMAND: &str = "__qaqh-sandbox-probe-network";

#[cfg(feature = "host")]
pub const HELPER_ENV: &str = "QAQH_SANDBOX_EXEC";

#[cfg(feature = "host")]
static HELPER_EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Register the executable path implementing [`helper_main`] without mutating
/// process environment variables (replaces legacy `unsafe set_var`).
#[cfg(feature = "host")]
pub fn set_helper_path(path: PathBuf) {
    let _ = HELPER_EXE.set(path);
}

/// Resolve the registered sandbox helper executable path.
#[cfg(feature = "host")]
pub fn helper_exe_path() -> Option<PathBuf> {
    if let Some(path) = HELPER_EXE.get() {
        return Some(path.clone());
    }
    std::env::var_os(HELPER_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxLaunch {
    pub backend: SandboxBackend,
    pub request: Option<Vec<u8>>,
    pub sbx_policy_json: Option<String>,
    /// B3: fixed minimal environment for the outer wrapper process (`bwrap` /
    /// helper). When `Some`, callers MUST clear the command env and apply ONLY
    /// these variables; caller env travels inside `request`.
    pub wrapper_env: Option<Vec<(String, String)>>,
}

#[cfg(feature = "host")]
const HELPER_BINARY_NAME: &str = if cfg!(windows) {
    "qaqh-sandbox-exec.exe"
} else {
    "qaqh-sandbox-exec"
};

/// Prefer a dedicated sibling `qaqh-sandbox-exec` binary (small footprint,
/// no host daemon dependencies) when bundled alongside `current_exe`;
/// otherwise fall back to `current_exe` (single-binary dev layout).
#[cfg(feature = "host")]
fn resolve_helper_exe(current_exe: &std::path::Path) -> PathBuf {
    if let Some(dir) = current_exe.parent() {
        let sibling = dir.join(HELPER_BINARY_NAME);
        if sibling.is_file() {
            return sibling;
        }
    }
    current_exe.to_path_buf()
}

#[cfg(feature = "host")]
pub fn configure_from_current_exe() -> SandboxCapabilities {
    let capabilities = SandboxCapabilities::detect();

    if capabilities.platform != Platform::Android
        && (!capabilities.filesystem_write_isolation || !capabilities.network_isolation)
    {
        log::warn!(
            "sandbox: NO enforcement on this platform ({}); exec commands run with full user \
             privileges regardless of the declared sandbox spec — {}",
            capabilities.platform_str(),
            capabilities.detail
        );
        eprintln!(
            "[qaqh] WARNING: exec sandbox is NOT enforced on this platform ({}); \
             approved commands run with full user privileges",
            capabilities.platform_str()
        );
    }
    let register_helper = capabilities.bubblewrap
        || (capabilities.landlock && capabilities.seccomp)
        || matches!(
            capabilities.backend,
            SandboxBackend::WindowsProcessContainer
                | SandboxBackend::WindowsLayeredIsolationPsec
                | SandboxBackend::MacosSeatbelt
        );
    if register_helper {
        match std::env::current_exe() {
            Ok(current) => {
                let helper = resolve_helper_exe(&current);
                log::info!("sandbox: helper executable = {}", helper.display());
                set_helper_path(helper);
            }
            Err(error) => {
                log::warn!(
                    "sandbox: current executable unavailable; sandbox helper disabled: {error}"
                );
            }
        }
    }
    capabilities
}

#[cfg(feature = "host")]
pub fn filesystem_and_network_isolation_enforced() -> bool {
    let capabilities = SandboxCapabilities::detect();
    capabilities.filesystem_write_isolation && capabilities.network_isolation
}

#[cfg(feature = "host")]
pub fn exec_backend_enforces_write_isolation(spec: &SandboxSpec) -> bool {
    if !spec.enabled {
        return false;
    }
    #[cfg(windows)]
    {
        let resolved = crate::mxc::resolve_backend(spec);
        return matches!(
            resolved,
            Ok(SandboxBackend::WindowsProcessContainer
                | SandboxBackend::WindowsLayeredIsolationPsec)
        ) && SandboxCapabilities::detect().filesystem_write_isolation;
    }
    #[cfg(not(windows))]
    {
        let capabilities = SandboxCapabilities::detect();
        return capabilities.filesystem_write_isolation
            && matches!(
                resolve_backend(spec.backend, &capabilities),
                Ok(SandboxBackend::LinuxBubblewrap
                    | SandboxBackend::LinuxLandlockSeccomp
                    | SandboxBackend::MacosSeatbelt)
            );
    }
}

// Windows sandbox execution never wraps a caller-owned Command: MXC
// ProcessContainer has no in-place std::process::Command wrapper. The only
// supported entry points are qaqh_sandbox::mxc::run_blocking and mxc::spawn.
// Refusing is fail-closed: no bare/no-backend fallback.
#[cfg(all(feature = "host", windows))]
pub fn wrap_command(
    command: &mut Command,
    argv: &[String],
    cwd: Option<&str>,
    env: &[(String, String)],
    spec: &SandboxSpec,
) -> Result<SandboxLaunch, String> {
    let _ = (command, argv, cwd, env);
    if !spec.enabled {
        return Ok(SandboxLaunch {
            backend: SandboxBackend::None,
            request: None,
            sbx_policy_json: None,
            wrapper_env: None,
        });
    }
    Err("Windows sandbox uses qaqh_sandbox::mxc::run_blocking / mxc::spawn (MXC ProcessContainer); wrap_command is not supported and will not run unsandboxed".into())
}

#[cfg(all(feature = "host", not(windows)))]
pub fn wrap_command(
    command: &mut Command,
    argv: &[String],
    cwd: Option<&str>,
    env: &[(String, String)],
    spec: &SandboxSpec,
) -> Result<SandboxLaunch, String> {
    if !spec.enabled {
        return Ok(SandboxLaunch {
            backend: SandboxBackend::None,
            request: None,
            sbx_policy_json: None,
            wrapper_env: None,
        });
    }

    #[cfg(target_os = "macos")]
    {
        let _ = cwd;
        if argv.is_empty() {
            return Err("sandbox target argv is empty".into());
        }
        let capabilities = SandboxCapabilities::detect();
        let resolved_spec = canonicalize_spec(spec)?;
        let backend = resolve_backend(spec.backend, &capabilities)?;
        if backend != SandboxBackend::MacosSeatbelt {
            return Err(format!(
                "no enforcing macOS sandbox backend available (fail-closed): {}",
                capabilities.detail
            ));
        }
        let child_env = macos::env::ChildEnv::from_pairs(env)?.into_pairs();
        let (exe, args) = macos::seatbelt::build_sandbox_exec_argv(&resolved_spec, argv, &[])?;
        let mut cmd = Command::new(exe);
        cmd.args(&args);
        *command = cmd;
        return Ok(SandboxLaunch {
            backend,
            request: None,
            sbx_policy_json: None,
            wrapper_env: Some(child_env),
        });
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (command, argv, cwd, env);
        warn_spec_unenforced(spec);
        return Err(format!(
            "sandbox backend is unavailable on {} (fail-closed; request explicit escalated execution to run outside the sandbox)",
            std::env::consts::OS
        ));
    }

    #[cfg(target_os = "linux")]
    {
        if argv.is_empty() {
            return Err("sandbox target argv is empty".into());
        }
        let capabilities = SandboxCapabilities::detect();
        let resolved_spec = canonicalize_spec(spec)?;
        let backend = resolve_backend(spec.backend, &capabilities)?;

        let helper = helper_exe_path().ok_or_else(|| {
            "Linux sandbox helper is not configured (fail-closed; refusing unsandboxed execution)"
                .to_owned()
        })?;
        if helper.as_os_str().is_empty() {
            return Err("Linux sandbox helper path is empty".into());
        }
        let child_env = linux::env::ChildEnv::from_pairs(env)?.into_pairs();
        let mut inner_spec = resolved_spec.clone();
        inner_spec.backend = backend;
        let request = SandboxRequest {
            spec: inner_spec,
            argv: argv.to_vec(),
            env: child_env,
        };
        let payload = serde_json::to_vec(&request)
            .map_err(|error| format!("serialize sandbox request: {error}"))?;
        let wrapper_env = linux::env::WrapperEnv::minimal().into_pairs();

        log::debug!(
            target: "qaqh_sandbox",
            "{}",
            serde_json::json!({
                "event": "sandbox_backend_selected",
                "requested": spec.backend,
                "resolved": backend,
                "bubblewrap": capabilities.bubblewrap,
                "landlock": capabilities.landlock,
                "seccomp": capabilities.seccomp,
                "network": spec.network,
                "writable_roots": resolved_spec.writable_roots,
            })
        );

        match backend {
            SandboxBackend::LinuxBubblewrap => {
                let (bwrap_exe, bwrap_args) =
                    linux::bwrap::build_bwrap_argv(&resolved_spec, &helper, cwd, None)?;
                let mut cmd = Command::new(bwrap_exe);
                cmd.args(&bwrap_args);
                *command = cmd;
                Ok(SandboxLaunch {
                    backend,
                    request: Some(payload),
                    sbx_policy_json: None,
                    wrapper_env: Some(wrapper_env),
                })
            }
            SandboxBackend::LinuxLandlockSeccomp => {
                let mut cmd = Command::new(helper);
                cmd.arg(HELPER_SUBCOMMAND);
                *command = cmd;
                Ok(SandboxLaunch {
                    backend,
                    request: Some(payload),
                    sbx_policy_json: None,
                    wrapper_env: Some(wrapper_env),
                })
            }
            SandboxBackend::ProcessHardening | SandboxBackend::None => Err(format!(
                "no enforcing Linux sandbox backend available (fail-closed): {}",
                capabilities.detail
            )),
            SandboxBackend::WindowsProcessContainer
            | SandboxBackend::WindowsLayeredIsolationPsec => {
                Err("Windows ProcessContainer backend is only available on Windows".into())
            }
            SandboxBackend::MacosSeatbelt => {
                Err("macOS Seatbelt backend is only available on macOS".into())
            }
            SandboxBackend::Auto => unreachable!("resolve_backend removes Auto"),
        }
    }
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtySandboxLaunch {
    pub backend: SandboxBackend,
    pub argv: Vec<String>,
    pub payload_path: Option<PathBuf>,
    /// B3: fixed minimal environment for the outer PTY wrapper process.
    /// When `Some`, callers MUST pass ONLY these vars to the spawned PTY.
    pub wrapper_env: Option<Vec<(String, String)>>,
}

// ADR-0080: sandboxed Windows sessions use MXC pipes (mxc::spawn), not PTY.
// Refuse instead of silently launching a bare PTY process.
#[cfg(all(feature = "host", windows))]
pub fn prepare_pty_launch(
    argv: &[String],
    cwd: Option<&str>,
    env: &[(String, String)],
    spec: &SandboxSpec,
) -> Result<PtySandboxLaunch, String> {
    let _ = (cwd, env);
    if argv.is_empty() {
        return Err("pty sandbox target argv is empty".into());
    }
    if !spec.enabled {
        return Ok(PtySandboxLaunch {
            backend: SandboxBackend::None,
            argv: argv.to_vec(),
            payload_path: None,
            wrapper_env: None,
        });
    }
    Err("Windows sandbox sessions use pipes via qaqh_sandbox::mxc::spawn; prepare_pty_launch does not support MXC ProcessContainer and will not run unsandboxed".into())
}

#[cfg(all(feature = "host", not(windows)))]
pub fn prepare_pty_launch(
    argv: &[String],
    cwd: Option<&str>,
    env: &[(String, String)],
    spec: &SandboxSpec,
) -> Result<PtySandboxLaunch, String> {
    if argv.is_empty() {
        return Err("pty sandbox target argv is empty".into());
    }
    if !spec.enabled {
        return Ok(PtySandboxLaunch {
            backend: SandboxBackend::None,
            argv: argv.to_vec(),
            payload_path: None,
            wrapper_env: None,
        });
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cwd;
        let capabilities = SandboxCapabilities::detect();
        let resolved_spec = canonicalize_spec(spec)?;
        let backend = resolve_backend(spec.backend, &capabilities)?;
        if backend != SandboxBackend::MacosSeatbelt {
            return Err(format!(
                "no enforcing macOS sandbox backend available (fail-closed): {}",
                capabilities.detail
            ));
        }
        let child_env = macos::env::ChildEnv::from_pairs(env)?.into_pairs();
        let (exe, mut args) = macos::seatbelt::build_sandbox_exec_argv(&resolved_spec, argv, &[])?;
        let mut full_argv = Vec::with_capacity(args.len() + 1);
        full_argv.push(exe.to_string_lossy().into_owned());
        full_argv.append(&mut args);
        return Ok(PtySandboxLaunch {
            backend,
            argv: full_argv,
            payload_path: None,
            wrapper_env: Some(child_env),
        });
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (cwd, env);
        warn_spec_unenforced(spec);
        return Err(format!(
            "sandbox backend is unavailable on {} (fail-closed; request explicit escalated execution to run outside the sandbox)",
            std::env::consts::OS
        ));
    }

    #[cfg(target_os = "linux")]
    {
        let capabilities = SandboxCapabilities::detect();
        let resolved_spec = canonicalize_spec(spec)?;
        let backend = resolve_backend(spec.backend, &capabilities)?;
        let helper = helper_exe_path().ok_or_else(|| {
            "Linux sandbox helper is not configured (fail-closed; refusing unsandboxed PTY launch)"
                .to_owned()
        })?;
        if helper.as_os_str().is_empty() {
            return Err("Linux sandbox helper path is empty".into());
        }
        let child_env = linux::env::ChildEnv::from_pairs(env)?.into_pairs();
        let mut inner_spec = resolved_spec.clone();
        inner_spec.backend = backend;
        let request = SandboxRequest {
            spec: inner_spec,
            argv: argv.to_vec(),
            env: child_env,
        };
        let wrapper_env = linux::env::WrapperEnv::minimal().into_pairs();

        log::debug!(
            target: "qaqh_sandbox",
            "{}",
            serde_json::json!({
                "event": "sandbox_pty_backend_selected",
                "requested": spec.backend,
                "resolved": backend,
                "network": spec.network,
                "writable_roots": resolved_spec.writable_roots,
            })
        );

        match backend {
            SandboxBackend::LinuxLandlockSeccomp => {
                let payload_path = linux::payload::write_pty_payload(&request)?;
                Ok(PtySandboxLaunch {
                    backend,
                    argv: vec![
                        helper.to_string_lossy().into_owned(),
                        HELPER_PTY_SUBCOMMAND.to_string(),
                        payload_path.to_string_lossy().into_owned(),
                    ],
                    payload_path: Some(payload_path),
                    wrapper_env: Some(wrapper_env),
                })
            }
            SandboxBackend::LinuxBubblewrap => {
                let payload_path = linux::payload::write_pty_payload(&request)?;
                match linux::bwrap::build_bwrap_argv(
                    &resolved_spec,
                    &helper,
                    cwd,
                    Some(&payload_path),
                ) {
                    Ok((bwrap_exe, mut bwrap_args)) => {
                        let mut full_argv = Vec::with_capacity(bwrap_args.len() + 1);
                        full_argv.push(bwrap_exe.to_string_lossy().into_owned());
                        full_argv.append(&mut bwrap_args);
                        Ok(PtySandboxLaunch {
                            backend,
                            argv: full_argv,
                            payload_path: Some(payload_path),
                            wrapper_env: Some(wrapper_env),
                        })
                    }
                    Err(error) => {
                        let _ = std::fs::remove_file(&payload_path);
                        Err(error)
                    }
                }
            }
            SandboxBackend::ProcessHardening | SandboxBackend::None => Err(format!(
                "no enforcing Linux sandbox backend available (fail-closed): {}",
                capabilities.detail
            )),
            SandboxBackend::WindowsProcessContainer
            | SandboxBackend::WindowsLayeredIsolationPsec => {
                Err("Windows ProcessContainer backend is only available on Windows".into())
            }
            SandboxBackend::MacosSeatbelt => {
                Err("macOS Seatbelt backend is only available on macOS".into())
            }
            SandboxBackend::Auto => unreachable!("resolve_backend removes Auto"),
        }
    }
}

#[cfg(all(feature = "host", not(any(windows, target_os = "linux", target_os = "macos"))))]
fn warn_spec_unenforced(spec: &SandboxSpec) {
    static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if WARNED.set(()).is_ok() {
        log::warn!(
            target: "qaqh_sandbox",
            "{}",
            serde_json::json!({
                "event": "sandbox_spec_unenforced",
                "platform": std::env::consts::OS,
                "network": spec.network,
                "writable_roots": spec.writable_roots,
                "note": "declared sandbox spec cannot be enforced on this platform; \
                         command runs with full user privileges",
            })
        );
    }
}

#[cfg(all(feature = "host", not(windows)))]
fn canonicalize_spec(spec: &SandboxSpec) -> Result<SandboxSpec, String> {
    let mut resolved = spec.clone();
    let mut canonical_roots = Vec::with_capacity(spec.writable_roots.len());
    for root in &spec.writable_roots {
        match std::fs::canonicalize(root) {
            Ok(canonical) => canonical_roots.push(canonical),
            // Drop vanished extra granted roots (shrinks permissions, fail-closed);
            // keep missing workspace_root and all non-NotFound errors as hard failures.
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && spec.workspace_root.as_deref() != Some(root.as_path()) =>
            {
                log::debug!(
                    target: "qaqh_sandbox",
                    "dropping vanished extra writable root {}: {error}",
                    root.display()
                );
            }
            Err(error) => {
                return Err(format!(
                    "canonicalize sandbox writable root {}: {error}",
                    root.display()
                ));
            }
        }
    }
    resolved.writable_roots = canonical_roots;
    Ok(resolved)
}

#[cfg(all(feature = "host", any(not(windows), test)))]
fn resolve_backend(
    requested: SandboxBackend,
    capabilities: &SandboxCapabilities,
) -> Result<SandboxBackend, String> {
    match requested {
        SandboxBackend::Auto => {
            if capabilities.platform == Platform::Macos
                && capabilities.backend == SandboxBackend::MacosSeatbelt
            {
                Ok(SandboxBackend::MacosSeatbelt)
            } else if capabilities.bubblewrap {
                Ok(SandboxBackend::LinuxBubblewrap)
            } else if capabilities.landlock && capabilities.seccomp {
                Ok(SandboxBackend::LinuxLandlockSeccomp)
            } else {
                Ok(SandboxBackend::ProcessHardening)
            }
        }
        SandboxBackend::MacosSeatbelt
            if capabilities.platform == Platform::Macos
                && capabilities.backend == SandboxBackend::MacosSeatbelt =>
        {
            Ok(SandboxBackend::MacosSeatbelt)
        }
        SandboxBackend::MacosSeatbelt => Err(format!(
            "macOS Seatbelt requested but unavailable: {}",
            capabilities.detail
        )),
        SandboxBackend::LinuxBubblewrap if capabilities.bubblewrap => {
            Ok(SandboxBackend::LinuxBubblewrap)
        }
        SandboxBackend::LinuxBubblewrap => Err(format!(
            "bubblewrap requested but unavailable: {}",
            capabilities.detail
        )),
        SandboxBackend::LinuxLandlockSeccomp if capabilities.landlock && capabilities.seccomp => {
            Ok(SandboxBackend::LinuxLandlockSeccomp)
        }
        SandboxBackend::LinuxLandlockSeccomp => Err(format!(
            "Landlock/seccomp requested but unavailable: {}",
            capabilities.detail
        )),
        SandboxBackend::WindowsProcessContainer => {
            Err("Windows ProcessContainer backend is only available on Windows".into())
        }
        other => Ok(other),
    }
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxDenialReason {
    PermissionDenied,
    OperationNotPermitted,
    ReadOnlyFileSystem,
    PolicyDenied,
}

#[cfg(feature = "host")]
impl SandboxDenialReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PermissionDenied => "permission_denied",
            Self::OperationNotPermitted => "operation_not_permitted",
            Self::ReadOnlyFileSystem => "read_only_file_system",
            Self::PolicyDenied => "policy_denied",
        }
    }
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SandboxDenial {
    pub backend: SandboxBackend,
    pub reason: SandboxDenialReason,
    pub exit_code: Option<i32>,
    pub output_snippet: String,
}

#[cfg(feature = "host")]
pub fn classify_denial(
    backend: SandboxBackend,
    exit_code: Option<i32>,
    output: &str,
) -> Option<SandboxDenial> {
    if !matches!(
        backend,
        SandboxBackend::LinuxBubblewrap
            | SandboxBackend::LinuxLandlockSeccomp
            | SandboxBackend::MacosSeatbelt
    ) {
        return None;
    }
    if exit_code == Some(0) || matches!(exit_code, Some(2 | 126 | 127)) {
        return None;
    }

    let lower = output.to_ascii_lowercase();
    let reason = if lower.contains("read-only file system") {
        SandboxDenialReason::ReadOnlyFileSystem
    } else if lower.contains("operation not permitted") {
        SandboxDenialReason::OperationNotPermitted
    } else if lower.contains("permission denied")
        || lower.contains("access is denied")
        || output.contains("拒绝访问")
        || output.contains("权限不足")
    {
        SandboxDenialReason::PermissionDenied
    } else if lower.contains("seccomp") || lower.contains("landlock") || lower.contains("sandbox") {
        SandboxDenialReason::PolicyDenied
    } else {
        return None;
    };

    let output_snippet = output.chars().take(512).collect();
    Some(SandboxDenial {
        backend,
        reason,
        exit_code,
        output_snippet,
    })
}

#[cfg(feature = "host")]
pub fn record_denial_if_any(
    backend: SandboxBackend,
    exit_code: Option<i32>,
    output: &str,
    tool_call_id: &str,
    command: &str,
    secrets: &[String],
) {
    let Some(denial) = classify_denial(backend, exit_code, output) else {
        return;
    };
    log::warn!(
        target: "qaqh_sandbox",
        "{}",
        serde_json::json!({
            "event": "sandbox_denial",
            "backend": denial.backend,
            "reason": denial.reason.as_str(),
            "exit_code": denial.exit_code,
            "tool_call_id": tool_call_id,
            "command": command,
            "output_snippet": redact_text(&denial.output_snippet, secrets),
        })
    );
}

#[cfg(feature = "host")]
pub fn redact_text(text: &str, secrets: &[String]) -> String {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| !secret.is_empty())
        .collect();
    ordered.sort_by_key(|secret| std::cmp::Reverse(secret.chars().count()));
    let mut out = text.to_owned();
    for secret in ordered {
        out = out.replace(secret, "[redacted]");
    }
    out
}

#[cfg(feature = "host")]
pub fn probe_network_main(unix_sock_path: Option<&str>) -> i32 {
    #[cfg(target_os = "linux")]
    {
        let mut denied_details = Vec::new();
        match std::net::TcpStream::connect("127.0.0.1:9") {
            Ok(_) => {
                eprintln!("network unexpectedly allowed: ipv4");
                return 2;
            }
            Err(error) => denied_details.push(format!("ipv4={error}")),
        }
        match std::net::TcpStream::connect("[::1]:9") {
            Ok(_) => {
                eprintln!("network unexpectedly allowed: ipv6");
                return 2;
            }
            Err(error) => denied_details.push(format!("ipv6={error}")),
        }
        let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            if let Some(sock) = unix_sock_path {
                if std::os::unix::net::UnixStream::connect(sock).is_ok() {
                    eprintln!("network unexpectedly allowed: af_unix_connect");
                    return 2;
                }
            }
            eprintln!("network unexpectedly allowed: af_unix_socket");
            return 2;
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EPERM) {
            eprintln!("af_unix socket failed with unexpected errno: {err}");
            return 2;
        }
        denied_details.push(format!("af_unix={err}"));
        eprintln!("network denied: {}", denied_details.join(", "));
        23
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = unix_sock_path;
        eprintln!("qaqh-sandbox: network probe is Linux-only");
        1
    }
}

#[cfg(feature = "host")]
pub fn helper_main() -> i32 {
    if std::env::args().nth(1).as_deref() == Some(fs_worker::FS_WORKER_SUBCOMMAND) {
        return fs_worker::fs_worker_main();
    }
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(win_iso::ISO_PSEC_PTY_SUBCOMMAND) {
        return win_iso::iso_psec_pty_main();
    }
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args().skip(1);
        match args.next().as_deref() {
            Some(HELPER_PTY_SUBCOMMAND) => match args.next() {
                Some(payload_path) => match linux::run_helper_pty(&payload_path) {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("qaqh-sandbox: {error}");
                        1
                    }
                },
                None => {
                    eprintln!("qaqh-sandbox: {HELPER_PTY_SUBCOMMAND} requires a payload path");
                    2
                }
            },
            Some(HELPER_SUBCOMMAND) => match linux::run_helper() {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("qaqh-sandbox: {error}");
                    1
                }
            },
            Some(HELPER_PROBE_NETWORK_SUBCOMMAND) => {
                probe_network_main(args.next().as_deref())
            }
            Some(unknown) => {
                eprintln!("qaqh-sandbox: unknown helper subcommand: {unknown}");
                2
            }
            None => {
                eprintln!("qaqh-sandbox: missing helper subcommand");
                2
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("qaqh-sandbox: Linux sandbox helper is unavailable on this platform");
        1
    }
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSupport {
    pub capabilities: SandboxCapabilities,
    pub helper_path: Option<PathBuf>,
}

#[cfg(feature = "host")]
pub fn support() -> SandboxSupport {
    SandboxSupport {
        capabilities: SandboxCapabilities::detect(),
        helper_path: helper_exe_path(),
    }
}

#[cfg(all(test, feature = "host"))]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_bubblewrap_then_landlock() {
        let bwrap = SandboxCapabilities {
            platform: Platform::Linux,
            backend: SandboxBackend::LinuxBubblewrap,
            landlock: true,
            seccomp: true,
            bubblewrap: true,
            filesystem_write_isolation: true,
            network_isolation: true,
            process_hardening: true,
            detail: "test".into(),
        };
        assert_eq!(
            resolve_backend(SandboxBackend::Auto, &bwrap).expect("bwrap"),
            SandboxBackend::LinuxBubblewrap
        );

        let landlock = SandboxCapabilities {
            bubblewrap: false,
            backend: SandboxBackend::LinuxLandlockSeccomp,
            ..bwrap
        };
        assert_eq!(
            resolve_backend(SandboxBackend::Auto, &landlock).expect("landlock"),
            SandboxBackend::LinuxLandlockSeccomp
        );
    }

    #[test]
    fn explicit_missing_backend_fails_closed() {
        let capabilities = SandboxCapabilities {
            platform: Platform::Linux,
            backend: SandboxBackend::ProcessHardening,
            landlock: false,
            seccomp: false,
            bubblewrap: false,
            filesystem_write_isolation: false,
            network_isolation: false,
            process_hardening: true,
            detail: "test".into(),
        };
        assert!(resolve_backend(SandboxBackend::LinuxBubblewrap, &capabilities).is_err());
        assert!(resolve_backend(SandboxBackend::LinuxLandlockSeccomp, &capabilities).is_err());
    }

    #[test]
    fn denial_classifier_recognizes_read_only_filesystem() {
        let denial = classify_denial(
            SandboxBackend::LinuxBubblewrap,
            Some(1),
            "sh: /tmp/out: Read-only file system",
        )
        .expect("denial");
        assert_eq!(denial.reason, SandboxDenialReason::ReadOnlyFileSystem);
        assert_eq!(denial.backend, SandboxBackend::LinuxBubblewrap);
    }

    #[test]
    fn resolve_helper_exe_prefers_sibling_binary_when_present() {
        let dir = tempfile::tempdir().expect("tempdir");
        let daemon = dir.path().join(if cfg!(windows) { "qaqh.exe" } else { "qaqh" });
        std::fs::write(&daemon, b"daemon").expect("write daemon");

        // No sibling helper: fall back to current exe.
        assert_eq!(resolve_helper_exe(&daemon), daemon);

        // Dedicated sibling helper present: prefer it.
        let helper = dir.path().join(HELPER_BINARY_NAME);
        std::fs::write(&helper, b"helper").expect("write helper");
        assert_eq!(resolve_helper_exe(&daemon), helper);
    }

    #[test]
    fn redact_text_replaces_longest_first_and_skips_empty() {

        let secrets = vec!["abc".to_string(), "abcdef".to_string(), String::new()];
        assert_eq!(
            redact_text("k=abcdef k2=abc k3=", &secrets),
            "k=[redacted] k2=[redacted] k3="
        );
        assert_eq!(redact_text("plain", &[]), "plain");
    }

    #[cfg(not(windows))]
    #[test]
    fn canonicalize_spec_drops_vanished_extra_root_but_fails_missing_workspace_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let gone_extra = tmp.path().join("gone-extra");

        let mut spec = SandboxSpec::workspace_write(ws.clone());
        spec.writable_roots.push(gone_extra);
        let resolved = canonicalize_spec(&spec).expect("vanished extra root should be dropped");
        assert_eq!(
            resolved.writable_roots,
            vec![std::fs::canonicalize(&ws).expect("canon ws")]
        );

        let missing_ws = tmp.path().join("missing-ws");
        let missing_spec = SandboxSpec::workspace_write(missing_ws);
        assert!(
            canonicalize_spec(&missing_spec).is_err(),
            "missing workspace_root must stay fail-closed"
        );
    }
}
