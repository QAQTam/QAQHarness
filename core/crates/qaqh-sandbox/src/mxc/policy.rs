//! MXC ProcessContainer policy generator and SDK boundary.
//!
//! This is the ONLY production module that names `mxc_sdk` types or calls the
//! SDK. Everything else in `qaqh-sandbox` (and downstream `qaqh-tools`) sees
//! only QAQH-owned types.
//!
//! The generated policy is always the strict production shape:
//! `Containment::ProcessContainer(ProcessContainerConfig::default())`, explicit
//! `FilesystemPolicy` rw/ro/deny lists from [`PreparedPlan`], network deny by
//! default (egress allow only when `SandboxSpec.network == Allow`; ingress and
//! host loopback stay denied), `UiPolicy { disable: false, clipboard: None,
//! allow_input_injection: false }`, explicit environment with
//! `inherit_default_environment = Some(false)`. Learning mode, capture-denials,
//! dev/audit entry points and extra capabilities are never configured.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use mxc_sdk::v1::configs::ProcessContainerConfig;
use mxc_sdk::v1::{
    ClipboardPolicy, ContainerRequest, Containment, ErrorCode as SdkErrorCode, FilesystemPolicy,
    MxcProcess, NetworkAction, NetworkEgressPolicy, NetworkIngressPolicy, NetworkPolicy,
    SpawnOptions, StreamCloser, UiPolicy, WaitResult,
};

use super::error::{MxcError, MxcErrorCode, is_enterprise_policy_blocked};
use super::plan::{PreparedPlan, build_plan};
use super::request::MxcRunRequest;

/// Generate the production-shaped MXC request from a public run request.
pub(crate) fn prepare(request: MxcRunRequest) -> Result<PreparedLaunch, MxcError> {
    let plan = build_plan(request)?;
    Ok(prepared_launch_from_plan(plan))
}

pub(crate) fn prepared_launch_from_plan(plan: PreparedPlan) -> PreparedLaunch {
    let PreparedPlan {
        command_line,
        cwd,
        env,
        readwrite,
        readonly,
        denied,
        network,
        timeout,
        timeout_ms,
        cancel,
        redactions,
    } = plan;
    let egress_default = match network {
        qaqh_config_schema::policy::NetworkPolicy::Allow => NetworkAction::Allow,
        qaqh_config_schema::policy::NetworkPolicy::Deny => NetworkAction::Deny,
    };
    let network_policy = NetworkPolicy {
        egress: Some(NetworkEgressPolicy {
            default: Some(egress_default),
            allow: None,
            deny: None,
        }),
        ingress: Some(NetworkIngressPolicy {
            default: Some(NetworkAction::Deny),
            host_loopback: Some(NetworkAction::Deny),
        }),
        runtime_config: None,
    };
    let filesystem = FilesystemPolicy {
        readwrite_paths: readwrite.iter().map(|p| p.as_str().to_owned()).collect(),
        readonly_paths: readonly.iter().map(|p| p.as_str().to_owned()).collect(),
        denied_paths: denied.iter().map(|p| p.as_str().to_owned()).collect(),
        clear_policy_on_exit: None,
    };
    let ui = UiPolicy {
        disable: false,
        clipboard: ClipboardPolicy::None,
        allow_input_injection: false,
    };
    let request = ContainerRequest {
        command: command_line,
        filesystem: Some(filesystem),
        network: Some(network_policy),
        ui: Some(ui),
        timeout_ms,
        containment: Containment::ProcessContainer(ProcessContainerConfig::default()),
        container_name: None,
        working_directory: Some(cwd.as_str().to_owned()),
        environment: Some(env),
        inherit_default_environment: Some(false),
    };
    PreparedLaunch {
        request,
        timeout,
        cancel,
        redactions,
    }
}

/// A fully generated request, ready for static probing or a real launch.
pub(crate) struct PreparedLaunch {
    request: ContainerRequest,
    pub(crate) timeout: Option<Duration>,
    pub(crate) cancel: Option<Arc<AtomicBool>>,
    redactions: Vec<String>,
}

impl PreparedLaunch {
    /// Static `probe(Some(request))` precondition. Advisory only; never proof.
    pub(crate) fn static_probe(&self) -> Result<StaticProbe, MxcError> {
        match mxc_sdk::v1::probe(Some(&self.request)) {
            Ok(output) => Ok(StaticProbe {
                tier: output.tier.map(str::to_owned),
                error: output.error,
                needs_dacl_augmentation: output.needs_dacl_augmentation,
                warnings: output.warnings,
                base_container_api_present: output.probes.base_container_api_present,
                base_container_supports_deny_paths: output
                    .probes
                    .base_container_supports_deny_paths,
            }),
            Err(error) => Err(map_sdk_error(&error, &self.redactions)),
        }
    }

    /// Launch the process via the typed MXC `spawn` path (separate pipes).
    pub(crate) fn spawn(self) -> Result<BackendProcess, MxcError> {
        match mxc_sdk::v1::spawn(self.request, SpawnOptions::default()) {
            Ok(process) => Ok(BackendProcess {
                process,
                redactions: self.redactions,
            }),
            Err(error) => {
                let mapped = map_sdk_error(&error, &self.redactions);
                if mapped.code().invalidates_proof() {
                    crate::enforcement::invalidate_runtime_proof();
                }
                Err(mapped)
            }
        }
    }
}

/// Result of the strictly advisory static probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaticProbe {
    pub(crate) tier: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) needs_dacl_augmentation: Option<bool>,
    pub(crate) warnings: Vec<String>,
    pub(crate) base_container_api_present: bool,
    pub(crate) base_container_supports_deny_paths: bool,
}

impl StaticProbe {
    /// Requirements from ADR-0080 / boundaries B1 for entering the behavioral probe.
    pub(crate) fn unmet_requirements(&self) -> Vec<&'static str> {
        let mut unmet = Vec::new();
        if self.tier.as_deref() != Some("base-container") {
            unmet.push("tier=base-container");
        }
        if self.error.is_some() {
            unmet.push("probe.error");
        }
        if self.needs_dacl_augmentation != Some(false) {
            unmet.push("needsDaclAugmentation=false");
        }
        if !self.base_container_api_present {
            unmet.push("baseContainerApiPresent");
        }
        if !self.base_container_supports_deny_paths {
            unmet.push("baseContainerSupportsDenyPaths");
        }
        unmet
    }
}

/// Advisory host capability report (diagnostic only; never proof).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostReport {
    pub(crate) is_supported: bool,
    pub(crate) reason: Option<String>,
    pub(crate) available_methods: Vec<String>,
    pub(crate) process_container_backend_available: bool,
    pub(crate) process_container_tier: Option<String>,
    pub(crate) warnings: Vec<String>,
}

pub(crate) fn host_report() -> HostReport {
    let support = mxc_sdk::v1::platform_support();
    let backends = mxc_sdk::v1::available_backends();
    let mut process_container_backend_available = false;
    let mut process_container_tier = None;
    let mut warnings = Vec::new();
    for backend in backends {
        if backend.backend.eq_ignore_ascii_case("processcontainer") {
            process_container_backend_available = true;
            process_container_tier = backend.tier;
            warnings.extend(backend.warnings);
        }
    }
    HostReport {
        is_supported: support.is_supported,
        reason: support.reason,
        available_methods: support.available_methods,
        process_container_backend_available,
        process_container_tier,
        warnings,
    }
}

/// Opaque exit result from the SDK boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendExit {
    Exited(i32),
    TimedOut,
}

/// Opaque stream closer wrapper (keeps `mxc_sdk` types inside this module).
pub(crate) struct BackendStreamCloser {
    inner: StreamCloser,
}

impl BackendStreamCloser {
    pub(crate) fn close(self) {
        self.inner.close();
    }
}

/// A live SDK process. Handles structured wait/kill errors, redacts warnings
/// and revokes the enforcement proof on any real backend/wait/kill failure.
pub(crate) struct BackendProcess {
    process: MxcProcess,
    redactions: Vec<String>,
}

impl BackendProcess {
    pub(crate) fn id(&self) -> u32 {
        self.process.id()
    }

    pub(crate) fn take_stdin(&mut self) -> Option<Box<dyn Write + Send>> {
        self.process.take_stdin()
    }

    pub(crate) fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.process.take_stdout()
    }

    pub(crate) fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.process.take_stderr()
    }

    pub(crate) fn stdout_closer(&self) -> Option<BackendStreamCloser> {
        self.process
            .stdout_closer()
            .map(|inner| BackendStreamCloser { inner })
    }

    pub(crate) fn stderr_closer(&self) -> Option<BackendStreamCloser> {
        self.process
            .stderr_closer()
            .map(|inner| BackendStreamCloser { inner })
    }

    pub(crate) fn try_wait(&mut self) -> Result<Option<BackendExit>, MxcError> {
        match self.process.try_wait_detailed() {
            Ok(None) => Ok(None),
            Ok(Some(WaitResult::Exited(code))) => Ok(Some(BackendExit::Exited(code))),
            Ok(Some(WaitResult::TimedOut)) => Ok(Some(BackendExit::TimedOut)),
            Err(error) => {
                let mapped = map_sdk_error(&error, &self.redactions);
                if mapped.code().invalidates_proof() {
                    crate::enforcement::invalidate_runtime_proof();
                }
                Err(mapped)
            }
        }
    }

    pub(crate) fn wait(&mut self) -> Result<BackendExit, MxcError> {
        match self.process.wait_detailed() {
            Ok(WaitResult::Exited(code)) => Ok(BackendExit::Exited(code)),
            Ok(WaitResult::TimedOut) => Ok(BackendExit::TimedOut),
            Err(error) => {
                let mapped = map_sdk_error(&error, &self.redactions);
                if mapped.code().invalidates_proof() {
                    crate::enforcement::invalidate_runtime_proof();
                }
                Err(mapped)
            }
        }
    }

    pub(crate) fn kill(&mut self) -> Result<(), MxcError> {
        match self.process.kill() {
            Ok(()) => Ok(()),
            Err(error) => {
                crate::enforcement::invalidate_runtime_proof();
                Err(MxcError::from_io("KillProcessTree", &error, &self.redactions))
            }
        }
    }

    pub(crate) fn warnings(&self) -> Vec<String> {
        self.process
            .warnings()
            .into_iter()
            .map(|warning| crate::redact_text(&warning, &self.redactions))
            .collect()
    }
}

fn map_code(code: SdkErrorCode) -> MxcErrorCode {
    match code {
        SdkErrorCode::MalformedRequest => MxcErrorCode::MalformedRequest,
        SdkErrorCode::UnsupportedContainment => MxcErrorCode::UnsupportedContainment,
        SdkErrorCode::UnsupportedPhase => MxcErrorCode::UnsupportedPhase,
        SdkErrorCode::BackendUnavailable => MxcErrorCode::BackendUnavailable,
        SdkErrorCode::MalformedId => MxcErrorCode::MalformedId,
        SdkErrorCode::StaleId => MxcErrorCode::StaleId,
        SdkErrorCode::NotProvisioned => MxcErrorCode::NotProvisioned,
        SdkErrorCode::NotStarted => MxcErrorCode::NotStarted,
        SdkErrorCode::AlreadyStarted => MxcErrorCode::AlreadyStarted,
        SdkErrorCode::AlreadyStopped => MxcErrorCode::AlreadyStopped,
        SdkErrorCode::PolicyValidation => MxcErrorCode::PolicyValidation,
        SdkErrorCode::BackendError => MxcErrorCode::BackendError,
    }
}

fn map_sdk_error(error: &mxc_sdk::v1::Error, redactions: &[String]) -> MxcError {
    let redacted_msg = crate::redact_text(&error.message, redactions);
    if is_enterprise_policy_blocked(error.native_code.as_deref(), &error.message) {
        return MxcError::structured(
            MxcErrorCode::EnterprisePolicyBlocked,
            redacted_msg,
            error.operation.clone(),
            error.native_code.clone(),
            Some(
                "Blocked by Windows Enterprise Agent Governance policy (AgentGovernanceCSP / AgentPolicy ceiling). \
                 The command was not run outside the sandbox; review organization AgentPolicy limits or request explicit approval."
                    .into(),
            ),
        );
    }
    MxcError::structured(
        map_code(error.code),
        redacted_msg,
        error.operation.clone(),
        error.native_code.clone(),
        error
            .remediation
            .as_deref()
            .map(|text| crate::redact_text(text, redactions)),
    )
}

#[cfg(test)]
mod tests;
