
#[cfg(feature = "host")]
use std::path::PathBuf;
#[cfg(feature = "host")]
use std::process::Command;

#[cfg(any(windows, test))]
pub mod win;

#[cfg(feature = "host")]
#[cfg(target_os = "linux")]
mod linux;

#[cfg(all(feature = "host", windows))]
#[cfg(windows)]
pub mod sbx_map;

#[cfg(feature = "host")]
pub mod capability;
#[cfg(feature = "host")]
pub mod enforcement;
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
pub use qaqh_config::policy::{NetworkPolicy, SandboxSpec};

#[cfg(feature = "host")]
pub const HELPER_SUBCOMMAND: &str = "__qaqh-sandbox-exec";

#[cfg(feature = "host")]
pub const HELPER_PTY_SUBCOMMAND: &str = "__qaqh-sandbox-exec-pty";

#[cfg(feature = "host")]
pub const HELPER_ENV: &str = "QAQH_SANDBOX_EXEC";

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxLaunch {

    pub backend: SandboxBackend,

    pub request: Option<Vec<u8>>,

    pub sbx_policy_json: Option<String>,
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
    if capabilities.landlock && capabilities.seccomp {
        match std::env::current_exe() {
            Ok(current) => {

                unsafe {
                    std::env::set_var(HELPER_ENV, current);
                }
            }
            Err(error) => {
                log::warn!(
                    "sandbox: current executable unavailable; Landlock fallback helper disabled: {error}"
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
        return matches!(
            sbx_map::resolve_windows_backend(spec).ok().flatten(),
            Some(SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect)
        ) && SandboxCapabilities::detect().filesystem_write_isolation;
    }
    #[cfg(not(windows))]
    {
        let capabilities = SandboxCapabilities::detect();
        return capabilities.filesystem_write_isolation
            && matches!(
                resolve_backend(spec.backend, &capabilities),
                Ok(SandboxBackend::LinuxBubblewrap | SandboxBackend::LinuxLandlockSeccomp)
            );
    }
}

#[cfg(feature = "host")]
pub fn wrap_command(
    command: &mut Command,
    argv: &[String],
    cwd: Option<&str>,
    spec: &SandboxSpec,
) -> Result<SandboxLaunch, String> {
    if !spec.enabled {
        return Ok(SandboxLaunch {
            backend: SandboxBackend::None,
            request: None,
            sbx_policy_json: None,
        });
    }

    #[cfg(windows)]
    if matches!(
        spec.backend,
        SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect
    ) || (spec.backend == SandboxBackend::Auto
        && sbx_map::redirect_promoted()
        && spec.workspace_root.is_some())
    {
        let backend = sbx_map::resolve_windows_backend(spec)?;
        let backend = backend.unwrap_or(SandboxBackend::WindowsToken);

        let mut resolved_spec = spec.clone();
        resolved_spec.backend = backend;
        let policy = sbx_map::map_policy(&resolved_spec);
        log::info!(
            target: "qaqh_sandbox",
            "{}",
            serde_json::json!({
                "event": "sandbox_backend_selected",
                "requested": spec.backend,
                "resolved": backend,
                "network": spec.network,
                "writable_roots": spec.writable_roots,
                "note": "token plane enforces writes only; network policy is NOT enforced",
            })
        );
        return Ok(SandboxLaunch {
            backend,
            request: None,
            sbx_policy_json: Some(
                serde_json::to_string(&policy)
                    .map_err(|error| format!("serialize sbx policy: {error}"))?,
            ),
        });
    }

    if !cfg!(target_os = "linux") {
        warn_spec_unenforced(spec);
        return Ok(SandboxLaunch {
            backend: SandboxBackend::None,
            request: None,
            sbx_policy_json: None,
        });
    }

    let capabilities = SandboxCapabilities::detect();
    let resolved_spec = canonicalize_spec(spec)?;
    let backend = resolve_backend(spec.backend, &capabilities)?;

    if backend == SandboxBackend::ProcessHardening {
        warn_spec_unenforced(spec);
    }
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
            configure_bubblewrap(command, argv, cwd, &resolved_spec)?;
            Ok(SandboxLaunch {
                backend,
                request: None,
                sbx_policy_json: None,
            })
        }
        SandboxBackend::LinuxLandlockSeccomp => {
            let Some(helper) = std::env::var_os(HELPER_ENV) else {
                if spec.backend == SandboxBackend::Auto {
                    return Ok(SandboxLaunch {
                        backend: SandboxBackend::None,
                        request: None,
                        sbx_policy_json: None,
                    });
                }
                return Err("Landlock/seccomp helper is not configured".into());
            };
            if helper.is_empty() {
                return Err("Landlock/seccomp helper path is empty".into());
            }
            let request = SandboxRequest {
                spec: resolved_spec,
                argv: argv.to_vec(),
            };
            let payload = serde_json::to_vec(&request)
                .map_err(|error| format!("serialize sandbox request: {error}"))?;
            *command = Command::new(helper);
            command.arg(HELPER_SUBCOMMAND);
            Ok(SandboxLaunch {
                backend,
                request: Some(payload),
                sbx_policy_json: None,
            })
        }
        SandboxBackend::ProcessHardening | SandboxBackend::None => Ok(SandboxLaunch {
            backend,
            request: None,
            sbx_policy_json: None,
        }),
        SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect => {

            warn_spec_unenforced(spec);
            Ok(SandboxLaunch {
                backend: SandboxBackend::None,
                request: None,
                sbx_policy_json: None,
            })
        }
        SandboxBackend::Auto => unreachable!("resolve_backend removes Auto"),
    }
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtySandboxLaunch {

    pub backend: SandboxBackend,

    pub argv: Vec<String>,

    pub payload_path: Option<PathBuf>,
}

#[cfg(feature = "host")]
static PTY_PAYLOAD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "host")]
fn write_pty_payload(request: &SandboxRequest) -> Result<PathBuf, String> {
    let payload = serde_json::to_vec(request)
        .map_err(|error| format!("serialize sandbox request: {error}"))?;
    let seq = PTY_PAYLOAD_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "qaqh-sandbox-pty-{}-{seq}.json",
        std::process::id()
    ));

    std::fs::write(&path, &payload).map_err(|error| format!("write sandbox payload: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

#[cfg(feature = "host")]
pub fn prepare_pty_launch(
    argv: &[String],
    cwd: Option<&str>,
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
        });
    }
    #[cfg(windows)]
    {
        if let Some(backend) = sbx_map::resolve_windows_backend(spec)? {
            return Ok(PtySandboxLaunch {
                backend,
                argv: argv.to_vec(),
                payload_path: None,
            });
        }
    }
    if !cfg!(target_os = "linux") {
        warn_spec_unenforced(spec);
        return Ok(PtySandboxLaunch {
            backend: SandboxBackend::None,
            argv: argv.to_vec(),
            payload_path: None,
        });
    }

    let capabilities = SandboxCapabilities::detect();
    let resolved_spec = canonicalize_spec(spec)?;
    let backend = resolve_backend(spec.backend, &capabilities)?;
    if backend == SandboxBackend::ProcessHardening {
        warn_spec_unenforced(spec);
    }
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
            let Some(helper) = std::env::var_os(HELPER_ENV) else {
                if spec.backend == SandboxBackend::Auto {
                    return Ok(PtySandboxLaunch {
                        backend: SandboxBackend::None,
                        argv: argv.to_vec(),
                        payload_path: None,
                    });
                }
                return Err("Landlock/seccomp helper is not configured".into());
            };
            if helper.is_empty() {
                return Err("Landlock/seccomp helper path is empty".into());
            }
            let request = SandboxRequest {
                spec: resolved_spec,
                argv: argv.to_vec(),
            };
            let payload_path = write_pty_payload(&request)?;
            Ok(PtySandboxLaunch {
                backend,
                argv: vec![
                    helper.to_string_lossy().into_owned(),
                    HELPER_PTY_SUBCOMMAND.to_string(),
                    payload_path.to_string_lossy().into_owned(),
                ],
                payload_path: Some(payload_path),
            })
        }
        SandboxBackend::LinuxBubblewrap => {
            let mut bwrap_argv: Vec<String> = vec![
                "bwrap".into(),
                "--die-with-parent".into(),
                "--unshare-all".into(),
            ];
            if spec.network == NetworkPolicy::Allow {
                bwrap_argv.push("--share-net".into());
            }
            bwrap_argv.extend(["--ro-bind".into(), "/".into(), "/".into()]);
            for root in &resolved_spec.writable_roots {
                let root = root.to_string_lossy().into_owned();
                bwrap_argv.extend(["--bind".into(), root.clone(), root]);
            }
            bwrap_argv.extend([
                "--dev".into(),
                "/dev".into(),
                "--proc".into(),
                "/proc".into(),
            ]);
            if let Some(cwd) = cwd {
                bwrap_argv.extend(["--chdir".into(), cwd.to_string()]);
            }
            bwrap_argv.push("--".into());
            bwrap_argv.extend(argv.iter().cloned());
            Ok(PtySandboxLaunch {
                backend,
                argv: bwrap_argv,
                payload_path: None,
            })
        }
        SandboxBackend::ProcessHardening | SandboxBackend::None => Ok(PtySandboxLaunch {
            backend,
            argv: argv.to_vec(),
            payload_path: None,
        }),
        SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect => {
            warn_spec_unenforced(spec);
            Ok(PtySandboxLaunch {
                backend: SandboxBackend::None,
                argv: argv.to_vec(),
                payload_path: None,
            })
        }
        SandboxBackend::Auto => unreachable!("resolve_backend removes Auto"),
    }
}

#[cfg(feature = "host")]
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

#[cfg(feature = "host")]
fn canonicalize_spec(spec: &SandboxSpec) -> Result<SandboxSpec, String> {
    let mut resolved = spec.clone();
    resolved.writable_roots = spec
        .writable_roots
        .iter()
        .map(|root| {
            std::fs::canonicalize(root).map_err(|error| {
                format!(
                    "canonicalize sandbox writable root {}: {error}",
                    root.display()
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(resolved)
}

#[cfg(feature = "host")]
fn resolve_backend(
    requested: SandboxBackend,
    capabilities: &SandboxCapabilities,
) -> Result<SandboxBackend, String> {
    match requested {
        SandboxBackend::Auto => {
            if capabilities.bubblewrap {
                Ok(SandboxBackend::LinuxBubblewrap)
            } else if capabilities.landlock && capabilities.seccomp {
                Ok(SandboxBackend::LinuxLandlockSeccomp)
            } else {
                Ok(SandboxBackend::ProcessHardening)
            }
        }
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
        other => Ok(other),
    }
}

#[cfg(feature = "host")]
fn configure_bubblewrap(
    command: &mut Command,
    argv: &[String],
    cwd: Option<&str>,
    spec: &SandboxSpec,
) -> Result<(), String> {
    if argv.is_empty() {
        return Err("bubblewrap target argv is empty".into());
    }
    let mut bwrap = Command::new("bwrap");
    bwrap.args(["--die-with-parent", "--unshare-all"]);
    if spec.network == NetworkPolicy::Allow {
        bwrap.arg("--share-net");
    }
    bwrap.args(["--ro-bind", "/", "/"]);
    for root in &spec.writable_roots {
        let root = root.to_string_lossy();
        bwrap.arg("--bind").arg(root.as_ref()).arg(root.as_ref());
    }
    bwrap.args(["--dev", "/dev", "--proc", "/proc"]);
    if let Some(cwd) = cwd {
        bwrap.arg("--chdir").arg(cwd);
    }
    bwrap.arg("--").args(argv);
    *command = bwrap;
    Ok(())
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
            | SandboxBackend::WindowsToken
            | SandboxBackend::WindowsRedirect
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
pub fn helper_main() -> i32 {
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args().skip(1);
        if args.next().as_deref() == Some(HELPER_PTY_SUBCOMMAND) {
            return match args.next() {
                Some(payload_path) => match linux::run_helper_pty(&payload_path) {
                    Ok(()) => 0,
                    Err(error) => {
                        eprintln!("qaqh-sandbox: {error}");
                        1
                    }
                },
                None => {
                    eprintln!("qaqh-sandbox: {HELPER_PTY_SUBCOMMAND} requires a payload path");
                    1
                }
            };
        }
        match linux::run_helper() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("qaqh-sandbox: {error}");
                1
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
        helper_path: std::env::var_os(HELPER_ENV).map(PathBuf::from),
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
    fn redact_text_replaces_longest_first_and_skips_empty() {

        let secrets = vec!["abc".to_string(), "abcdef".to_string(), String::new()];
        assert_eq!(
            redact_text("k=abcdef k2=abc k3=", &secrets),
            "k=[redacted] k2=[redacted] k3="
        );
        assert_eq!(redact_text("plain", &[]), "plain");
    }
}
