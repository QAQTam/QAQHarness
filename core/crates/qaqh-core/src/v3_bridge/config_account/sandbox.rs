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
        SandboxBackend::WindowsProcessContainer => SandboxBackendView::WindowsProcessContainer,
        SandboxBackend::WindowsLayeredIsolationPsec => {
            SandboxBackendView::WindowsLayeredIsolationPsec
        }
        SandboxBackend::MacosSeatbelt => SandboxBackendView::MacosSeatbelt,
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
        pty_supported: report.pty_supported,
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
        use qaqh_sandbox::preflight::{
            SandboxPreflightReport, SandboxPreflightState, SandboxPreflightStep,
            SandboxPreflightStepStatus,
        };

        let network_remediation =
            "无法建立有效的 loopback 负向测试；网络隔离保持“未实测”。修复环境后请重新自检。";
        let raw = SandboxPreflightReport {
            run_id: "preflight_mxc_test".into(),
            state: SandboxPreflightState::Completed,
            platform: "Windows".into(),
            effective_backend: qaqh_sandbox::SandboxBackend::WindowsProcessContainer,
            filesystem_write_enforced: true,
            network_isolation_enforced: false,
            pty_supported: false,
            elevated: false,
            progress_percent: 100,
            current_step_id: None,
            steps: vec![
                SandboxPreflightStep {
                    id: "mxc_platform".into(),
                    label: "MXC ProcessContainer 平台与后端预检（advisory）".into(),
                    status: SandboxPreflightStepStatus::Passed,
                    detail: "MXC 平台前置通过（advisory，不是证明）".into(),
                    remediation: None,
                    required: true,
                    duration_ms: Some(3),
                },
                SandboxPreflightStep {
                    id: "mxc_policy_shape".into(),
                    label: "MXC 生产同形策略生成与静态前置 probe".into(),
                    status: SandboxPreflightStepStatus::Passed,
                    detail: "生产同形策略已生成并经静态 probe 前置；probe 仅作准入，不是证明".into(),
                    remediation: None,
                    required: true,
                    duration_ms: Some(5),
                },
                SandboxPreflightStep {
                    id: "mxc_write_isolation".into(),
                    label: "MXC 行为探针：授权写入正对照与越界/受保护路径写入拒绝".into(),
                    status: SandboxPreflightStepStatus::Passed,
                    detail: "授权目录写成功；越界写、受保护路径写被拒且宿主未变".into(),
                    remediation: None,
                    required: true,
                    duration_ms: Some(20),
                },
                SandboxPreflightStep {
                    id: "mxc_read_isolation".into(),
                    label: "MXC 行为探针：授权读取正对照与越权 canary 读取拒绝".into(),
                    status: SandboxPreflightStepStatus::Passed,
                    detail: "授权文件可读；未授权用户目录 canary 不可读".into(),
                    remediation: None,
                    required: true,
                    duration_ms: Some(15),
                },
                SandboxPreflightStep {
                    id: "mxc_network_isolation".into(),
                    label: "MXC 行为探针：默认拒绝宿主 loopback 网络".into(),
                    status: SandboxPreflightStepStatus::Warning,
                    detail: "网络维度 NotVerified（未实测）".into(),
                    remediation: Some(network_remediation.into()),
                    required: true,
                    duration_ms: Some(10),
                },
            ],
            remediations: vec![network_remediation.into()],
            started_at_ms: 10,
            finished_at_ms: Some(14),
        };

        let view = map_report(raw);
        assert_eq!(view.run_id, "preflight_mxc_test");
        assert_eq!(view.state, SandboxPreflightStateView::Completed);
        assert_eq!(view.platform, "Windows");
        assert_eq!(
            view.effective_backend,
            SandboxBackendView::WindowsProcessContainer
        );
        assert!(view.filesystem_write_enforced);
        assert!(!view.network_isolation_enforced);
        assert!(!view.elevated);
        assert_eq!(view.progress_percent, 100);
        assert_eq!(view.current_step_id, None);
        assert_eq!(
            view.steps
                .iter()
                .map(|step| step.id.as_str())
                .collect::<Vec<_>>(),
            [
                "mxc_platform",
                "mxc_policy_shape",
                "mxc_write_isolation",
                "mxc_read_isolation",
                "mxc_network_isolation",
            ]
        );
        assert_eq!(
            view.steps[0].status,
            SandboxPreflightStepStatusView::Passed
        );
        assert_eq!(
            view.steps[4].status,
            SandboxPreflightStepStatusView::Warning
        );
        assert_eq!(
            view.steps[4].remediation.as_deref(),
            Some(network_remediation)
        );
        assert!(view.steps[4].required);
        assert_eq!(view.steps[4].duration_ms, Some(10));
        assert_eq!(view.remediations, vec![network_remediation.to_string()]);
        assert_eq!(view.started_at_ms, 10);
        assert_eq!(view.finished_at_ms, Some(14));
    }
}
