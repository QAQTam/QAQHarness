//! 沙箱环境分步自检 V3 薄转发（复用 `qaqh_sandbox::preflight`，零重复探测逻辑）。

use qaqh_protocol::{ConfigResponse, RpcError};

#[cfg(not(feature = "local-exec"))]
use qaqh_protocol::ErrorCode;

#[cfg(feature = "local-exec")]
use qaqh_protocol::{
    SandboxBackendView, SandboxPreflightReportView, SandboxPreflightStateView,
    SandboxPreflightStepStatusView, SandboxPreflightStepView,
};

#[cfg(feature = "local-exec")]
use super::super::internal;

pub(super) async fn start_preflight(force: bool) -> Result<ConfigResponse, RpcError> {
    #[cfg(feature = "local-exec")]
    {
        let report = tokio::task::spawn_blocking(move || qaqh_sandbox::preflight::start(force))
            .await
            .map_err(|error| internal(format!("sandbox preflight start task: {error}")))?;
        Ok(ConfigResponse::SandboxPreflight(map_report(report)))
    }
    #[cfg(not(feature = "local-exec"))]
    {
        let _ = force;
        Err(crate::v3_server::error::rpc(
            ErrorCode::Unavailable,
            "沙箱自检需要启用 local-exec 特性",
        ))
    }
}

pub(super) async fn preflight_status() -> Result<ConfigResponse, RpcError> {
    #[cfg(feature = "local-exec")]
    {
        let report = tokio::task::spawn_blocking(qaqh_sandbox::preflight::status)
            .await
            .map_err(|error| internal(format!("sandbox preflight status task: {error}")))?;
        Ok(ConfigResponse::SandboxPreflight(map_report(report)))
    }
    #[cfg(not(feature = "local-exec"))]
    {
        Err(crate::v3_server::error::rpc(
            ErrorCode::Unavailable,
            "沙箱自检需要启用 local-exec 特性",
        ))
    }
}

#[cfg(feature = "local-exec")]
fn map_report(report: qaqh_sandbox::preflight::SandboxPreflightReport) -> SandboxPreflightReportView {
    use qaqh_sandbox::SandboxBackend;
    use qaqh_sandbox::preflight::{SandboxPreflightState, SandboxPreflightStepStatus};

    let effective_backend = match report.effective_backend {
        SandboxBackend::Auto => SandboxBackendView::Auto,
        SandboxBackend::LinuxBubblewrap => SandboxBackendView::LinuxBubblewrap,
        SandboxBackend::LinuxLandlockSeccomp => SandboxBackendView::LinuxLandlockSeccomp,
        SandboxBackend::ProcessHardening => SandboxBackendView::ProcessHardening,
        SandboxBackend::WindowsToken => SandboxBackendView::WindowsToken,
        SandboxBackend::WindowsRedirect => SandboxBackendView::WindowsRedirect,
        SandboxBackend::None => SandboxBackendView::None,
    };

    let state = match report.state {
        SandboxPreflightState::Idle => SandboxPreflightStateView::Idle,
        SandboxPreflightState::Running => SandboxPreflightStateView::Running,
        SandboxPreflightState::Completed => SandboxPreflightStateView::Completed,
        SandboxPreflightState::Failed => SandboxPreflightStateView::Failed,
    };

    let steps = report
        .steps
        .into_iter()
        .map(|step| SandboxPreflightStepView {
            id: step.id,
            label: step.label,
            status: match step.status {
                SandboxPreflightStepStatus::Pending => SandboxPreflightStepStatusView::Pending,
                SandboxPreflightStepStatus::Running => SandboxPreflightStepStatusView::Running,
                SandboxPreflightStepStatus::Passed => SandboxPreflightStepStatusView::Passed,
                SandboxPreflightStepStatus::Warning => SandboxPreflightStepStatusView::Warning,
                SandboxPreflightStepStatus::Failed => SandboxPreflightStepStatusView::Failed,
                SandboxPreflightStepStatus::Skipped => SandboxPreflightStepStatusView::Skipped,
            },
            detail: step.detail,
            remediation: step.remediation,
            required: step.required,
            duration_ms: step.duration_ms,
        })
        .collect();

    SandboxPreflightReportView {
        run_id: report.run_id,
        state,
        platform: report.platform,
        effective_backend,
        filesystem_write_enforced: report.filesystem_write_enforced,
        network_isolation_enforced: report.network_isolation_enforced,
        elevated: report.elevated,
        progress_percent: report.progress_percent,
        current_step_id: report.current_step_id,
        steps,
        remediations: report.remediations,
        started_at_ms: report.started_at_ms,
        finished_at_ms: report.finished_at_ms,
    }
}

#[cfg(all(test, feature = "local-exec"))]
mod tests {
    use super::*;

    #[test]
    fn map_report_preserves_fields_and_statuses() {
        let raw = qaqh_sandbox::preflight::SandboxPreflightReport {
            run_id: "preflight_test".into(),
            state: qaqh_sandbox::preflight::SandboxPreflightState::Completed,
            platform: "Windows".into(),
            effective_backend: qaqh_sandbox::SandboxBackend::WindowsRedirect,
            filesystem_write_enforced: true,
            network_isolation_enforced: false,
            elevated: false,
            progress_percent: 100,
            current_step_id: None,
            steps: vec![qaqh_sandbox::preflight::SandboxPreflightStep {
                id: "projfs_redirect".into(),
                label: "ProjFS".into(),
                status: qaqh_sandbox::preflight::SandboxPreflightStepStatus::Warning,
                detail: "disabled".into(),
                remediation: Some("DISM ...".into()),
                required: false,
                duration_ms: Some(4),
            }],
            remediations: vec!["DISM ...".into()],
            started_at_ms: 10,
            finished_at_ms: Some(14),
        };

        let view = map_report(raw);
        assert_eq!(view.state, SandboxPreflightStateView::Completed);
        assert_eq!(view.effective_backend, SandboxBackendView::WindowsRedirect);
        assert!(view.filesystem_write_enforced);
        assert!(!view.network_isolation_enforced);
        assert_eq!(view.progress_percent, 100);
        assert_eq!(view.steps.len(), 1);
        assert_eq!(view.steps[0].status, SandboxPreflightStepStatusView::Warning);
        assert_eq!(view.steps[0].remediation.as_deref(), Some("DISM ..."));
    }
}
