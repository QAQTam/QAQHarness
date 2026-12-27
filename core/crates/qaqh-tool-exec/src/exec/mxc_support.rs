//! Shared Windows MXC plumbing for `qaqh-tools` execution paths (ADR-0080).
//!
//! Builds the per-execution scratch directory, the explicit sandbox
//! environment (`windows_default` + tools minimal / overlay / caller / forced
//! layers with the historical last-writer-wins order), resolves the working
//! directory and maps every MXC failure to a typed, non-retryable tool error.
//! Only Windows sandboxed execution uses this module; non-sandboxed PTY/pipe
//! execution stays on the original host paths.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use qaqh_config_schema::policy::SandboxSpec;
use qaqh_sandbox::mxc::{MxcError, MxcErrorCode, SandboxEnvironment};
use qaqh_sandbox::redact_text;

use crate::tool_api::ToolExecutionError;

use super::mxc_toolchain::ReviewedToolchain;

/// Stable typed error codes surfaced by the Windows MXC execution layer.
pub(crate) const CODE_SANDBOX_UNAVAILABLE: &str = "sandbox_unavailable";
pub(crate) const CODE_SANDBOX_POLICY_REJECTED: &str = "sandbox_policy_rejected";
pub(crate) const CODE_SANDBOX_ENTERPRISE_POLICY_BLOCKED: &str = "sandbox_enterprise_policy_blocked";
pub(crate) const CODE_SANDBOX_SECURITY_WARNING: &str = "sandbox_security_warning";
pub(crate) const CODE_SANDBOX_EXECUTION_FAILED: &str = "sandbox_execution_failed";
pub(crate) const CODE_SANDBOX_TTY_UNSUPPORTED: &str = "sandbox_tty_unsupported";

/// Scratch directory backing TEMP/TMP/HOME/APPDATA/LOCALAPPDATA for one MXC
/// execution. The directory is created under the host temp directory and is
/// also granted as the request's writable scratch root.
pub(crate) struct MxcScratch {
    dir: tempfile::TempDir,
}

impl MxcScratch {
    pub(crate) fn create(kind: &str) -> Result<Self, MxcError> {
        let dir = tempfile::Builder::new()
            .prefix(&format!("qaqh-mxc-{kind}-"))
            .tempdir()
            .map_err(|error| {
                MxcError::internal(
                    "create_scratch",
                    format!("creating sandbox scratch directory failed: {error}"),
                )
            })?;
        Ok(Self { dir })
    }

    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Explicitly remove the scratch tree. A failed cleanup is logged (with
    /// the tool call id) instead of being silently ignored.
    pub(crate) fn cleanup(self, tool_call_id: &str) {
        let path = self.dir.path().to_path_buf();
        if let Err(error) = self.dir.close() {
            log::warn!(
                "[exec:mxc] scratch cleanup failed (tool_call_id={tool_call_id}, path={}): {error}",
                path.display()
            );
        }
    }
}

/// Ordered environment layers matching the historical child-environment
/// precedence: `minimal < overlay < caller < forced`.
pub(crate) struct MxcEnvLayers<'a> {
    pub(crate) minimal: &'a [(String, String)],
    pub(crate) overlay: &'a [(String, String)],
    pub(crate) caller: &'a [(String, String)],
    pub(crate) forced: &'a [(String, String)],
}

/// Variables owned by the sandbox environment (`windows_default`) rather than
/// by the tools host environment. The minimal layer is filtered for these so
/// host identity paths (`TEMP`, `USERPROFILE`, `PATH`, ...) never displace the
/// per-execution scratch or the reviewed sandbox `PATH`. Overlay / caller /
/// forced layers are applied verbatim so explicit overrides keep winning.
const SANDBOX_OWNED_KEYS: &[&str] = &[
    "PATH",
    "PATHEXT",
    "TMPDIR",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "APPDATA",
    "LOCALAPPDATA",
    "OS",
];

fn is_sandbox_owned(key: &str) -> bool {
    SANDBOX_OWNED_KEYS
        .iter()
        .any(|owned| key.eq_ignore_ascii_case(owned))
}

/// Build the explicit MXC environment. Every `SandboxEnvironment::set` failure
/// (forbidden hijack keys such as `NODE_OPTIONS`, malformed names, NUL values)
/// is propagated as an environment error: fail-closed, never silently dropped.
pub(crate) fn build_environment(
    scratch: &Path,
    layers: &MxcEnvLayers<'_>,
    toolchain: &ReviewedToolchain,
) -> Result<SandboxEnvironment, MxcError> {
    let mut env = SandboxEnvironment::windows_default(scratch)?;
    let system_path = env.get("PATH").unwrap_or_default().to_owned();

    for (key, value) in layers.minimal {
        if is_sandbox_owned(key) {
            continue;
        }
        env.set(key.clone(), value.clone())?;
    }
    for (key, value) in toolchain.env() {
        env.set(key.clone(), value.clone())?;
    }

    let mut path_dirs: Vec<String> = toolchain
        .path_dirs()
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    for dir in std::env::split_paths(&system_path) {
        let dir = dir.to_string_lossy().into_owned();
        if !dir.is_empty()
            && !path_dirs.iter().any(|existing| existing.eq_ignore_ascii_case(&dir))
        {
            path_dirs.push(dir);
        }
    }
    env.set("PATH", path_dirs.join(";"))?;

    for (key, value) in layers.overlay {
        env.set(key.clone(), value.clone())?;
    }
    for (key, value) in layers.caller {
        env.set(key.clone(), value.clone())?;
    }
    for (key, value) in layers.forced {
        env.set(key.clone(), value.clone())?;
    }
    Ok(env)
}

/// Secret candidates redacted from MXC runtime errors/warnings and denial
/// logs: caller-provided and overlay-provided values of 8+ characters.
pub(crate) fn collect_redactions(
    caller: Option<&[(String, String)]>,
    overlay: &[(String, String)],
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut secrets = Vec::new();
    for (_, value) in caller.into_iter().flatten().chain(overlay.iter()) {
        if value.chars().count() >= 8 && seen.insert(value.clone()) {
            secrets.push(value.clone());
        }
    }
    secrets
}

/// Resolve the MXC `cwd`. An explicit working directory must exist (typed
/// error otherwise; never silently replaced by scratch). Only when no cwd was
/// requested do we default to the workspace root / first writable root, with
/// the per-execution scratch as final fallback.
pub(crate) fn resolve_cwd(
    requested: Option<&str>,
    spec: &SandboxSpec,
    scratch: &Path,
) -> Result<PathBuf, MxcError> {
    if let Some(raw) = requested.map(str::trim).filter(|raw| !raw.is_empty()) {
        let path = qaqh_config_schema::platform::strip_trailing_separators(
            &std::path::absolute(raw)
                .map_err(|error| MxcError::path_rejected(format!("working directory rejected: {error}")))?,
        );
        qaqh_config_schema::platform::reject_link_or_reparse(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                MxcError::policy_validation("working directory does not exist")
            } else {
                MxcError::policy_validation(format!("working directory rejected: {error}"))
            }
        })?;
        return match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => Ok(path),
            Ok(_) => Err(MxcError::policy_validation(
                "working directory is not a directory",
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
                MxcError::policy_validation("working directory does not exist"),
            ),
            Err(error) => Err(MxcError::policy_validation(format!(
                "inspecting working directory failed: {error}"
            ))),
        };
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = &spec.workspace_root {
        candidates.push(root.clone());
    }
    candidates.extend(spec.writable_roots.iter().cloned());
    for candidate in candidates {
        if let Ok(absolute) = std::path::absolute(&candidate) {
            let absolute = qaqh_config_schema::platform::strip_trailing_separators(&absolute);
            if qaqh_config_schema::platform::reject_link_or_reparse(&absolute).is_ok()
                && std::fs::symlink_metadata(&absolute).is_ok_and(|meta| meta.is_dir())
            {
                return Ok(absolute);
            }
        }
    }
    Ok(scratch.to_path_buf())
}

/// Map the program in `argv[0]` to an executable MXC can actually launch.
///
/// MXC refuses to launch MSIX packaged apps inside the container
/// (`CreateProcessW(PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT)` fails), and
/// this host's PATH resolves `pwsh` to the packaged WindowsApps alias. For
/// sandboxed execution only, such `pwsh` argv is mapped to the reviewed
/// unpackaged `Program Files\PowerShell\7\pwsh.exe`. If no unpackaged install
/// exists the request fails closed with a clear error instead of trying the
/// packaged path or running bare.
pub(crate) fn sandbox_argv(
    argv: &[String],
    toolchain: &ReviewedToolchain,
) -> Result<Vec<String>, MxcError> {
    let Some(program) = argv.first() else {
        return Err(MxcError::invalid_request("sandbox argv must not be empty"));
    };
    if let Some(configured) = super::shell::shell_path_override("pwsh")
        && program.eq_ignore_ascii_case(&configured)
    {
        return Ok(argv.to_vec());
    }
    let normalized = program.replace('/', "\\").to_ascii_lowercase();
    let file_name = normalized.rsplit('\\').next().unwrap_or(normalized.as_str());
    let has_separator = normalized.contains('\\');
    let is_pwsh = file_name == "pwsh.exe" || (!has_separator && file_name == "pwsh");
    let is_packaged = file_name == "pwsh.exe"
        && normalized.contains("\\microsoft\\windowsapps\\microsoft.powershell");
    if !(is_packaged || (!has_separator && is_pwsh)) {
        return Ok(argv.to_vec());
    }
    let unpackaged = toolchain.pwsh_program().ok_or_else(|| {
        MxcError::environment_invalid(
            "host pwsh resolves to a packaged (MSIX) app that MXC cannot launch inside the sandbox; install an unpackaged PowerShell 7 under Program Files\\PowerShell\\7 or request explicit escalated execution",
        )
    })?;
    let mut mapped = argv.to_vec();
    mapped[0] = unpackaged.to_string_lossy().into_owned();
    Ok(mapped)
}

/// Map an MXC error to a typed, non-retryable tool error. The command did not
/// run outside the sandbox and must not be retried bare; the structured MXC
/// fields travel in `details.sandbox`.
pub(crate) fn tool_error(
    stage: &str,
    error: &MxcError,
    redactions: &[String],
) -> ToolExecutionError {
    let code = match error.code() {
        MxcErrorCode::BackendUnavailable => CODE_SANDBOX_UNAVAILABLE,
        MxcErrorCode::EnterprisePolicyBlocked => CODE_SANDBOX_ENTERPRISE_POLICY_BLOCKED,
        MxcErrorCode::SecurityWarning => CODE_SANDBOX_SECURITY_WARNING,
        MxcErrorCode::PolicyValidation
        | MxcErrorCode::PolicyShapeViolation
        | MxcErrorCode::UnsupportedContainment
        | MxcErrorCode::EnvironmentInvalid
        | MxcErrorCode::PathRejected
        | MxcErrorCode::InvalidRequest
        | MxcErrorCode::MalformedRequest => CODE_SANDBOX_POLICY_REJECTED,
        _ => CODE_SANDBOX_EXECUTION_FAILED,
    };
    let message = redact_text(&error.summary(), redactions);
    let hint = match code {
        CODE_SANDBOX_UNAVAILABLE => {
            "The command was not run outside the sandbox. MXC ProcessContainer is unavailable on this host; fix the sandbox backend or request explicit escalated execution."
        }
        CODE_SANDBOX_ENTERPRISE_POLICY_BLOCKED => {
            "The command was not run outside the sandbox. Windows Enterprise Agent Governance (AgentGovernanceCSP / AgentPolicy ceiling) blocked this sandbox policy; it is not a broken sandbox and was not retried bare."
        }
        _ => {
            "The command was not run outside the sandbox. Fix the sandbox policy/environment problem, or request explicit escalated execution."
        }
    };
    let details = serde_json::json!({
        "sandbox": {
            "stage": stage,
            "code": error.code().as_str(),
            "operation": error.operation(),
            "native_code": error.native_code(),
            "message": message,
        }
    });
    qaqh_tool_core::mutation_error::mutation_error_with_retryable(
        code,
        message,
        Some(false),
        Some(hint),
        details,
    )
}
