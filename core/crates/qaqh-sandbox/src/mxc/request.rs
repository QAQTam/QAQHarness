//! Public request description for one MXC-sandboxed execution and backend
//! resolution (Windows has exactly one backend: MXC ProcessContainer).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use qaqh_config_schema::policy::SandboxSpec;

use crate::SandboxBackend;

use super::env::SandboxEnvironment;
use super::error::MxcError;

/// One sandboxed execution request (public API consumed by qaqh-tools).
#[derive(Debug, Clone)]
pub struct MxcRunRequest {
    /// Admission decision / sandbox spec. `enabled` must be true; `backend`
    /// must be `Auto` or `WindowsProcessContainer`; `redirect` must be false.
    pub spec: SandboxSpec,
    /// Explicit argv (program + arguments), joined with Windows quoting rules.
    pub argv: Vec<String>,
    /// Working directory; must exist, be a directory and lie inside an
    /// authorized root.
    pub cwd: PathBuf,
    /// Explicit sandbox environment built with [`SandboxEnvironment`].
    pub env: SandboxEnvironment,
    /// Additional writable scratch directories (must already exist; usually
    /// the same scratch passed to [`SandboxEnvironment::windows_default`]).
    pub extra_writable: Vec<PathBuf>,
    /// Reviewed read-only toolchain directories/files (must already exist).
    pub readonly_paths: Vec<PathBuf>,
    /// Wall-clock timeout; also handed to MXC as `process.timeout`.
    pub timeout: Option<Duration>,
    /// Cooperative cancellation flag polled while the child is alive.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Secret strings redacted from runtime error text and warnings.
    pub redactions: Vec<String>,
}

impl MxcRunRequest {
    pub fn new(
        spec: SandboxSpec,
        argv: Vec<String>,
        cwd: impl Into<PathBuf>,
        env: SandboxEnvironment,
    ) -> Self {
        Self {
            spec,
            argv,
            cwd: cwd.into(),
            env,
            extra_writable: Vec::new(),
            readonly_paths: Vec::new(),
            timeout: None,
            cancel: None,
            redactions: Vec::new(),
        }
    }

    pub fn with_scratch(mut self, path: impl Into<PathBuf>) -> Self {
        self.extra_writable.push(path.into());
        self
    }

    pub fn with_readonly(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.readonly_paths.extend(paths);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }

    pub fn with_redactions(mut self, redactions: impl IntoIterator<Item = String>) -> Self {
        self.redactions.extend(redactions);
        self
    }
}

/// Windows has exactly one backend: MXC ProcessContainer. `Auto` resolves to
/// it; any other requested backend is rejected (fail-closed, never a fallback).
pub fn resolve_backend(spec: &SandboxSpec) -> Result<SandboxBackend, MxcError> {
    match spec.backend {
        SandboxBackend::Auto | SandboxBackend::WindowsProcessContainer => {
            Ok(SandboxBackend::WindowsProcessContainer)
        }
        SandboxBackend::WindowsLayeredIsolationPsec => {
            Ok(SandboxBackend::WindowsLayeredIsolationPsec)
        }
        other => Err(MxcError::unsupported_containment(format!(
            "backend {other:?} is not available on Windows; only MXC ProcessContainer is supported"
        ))),
    }
}
