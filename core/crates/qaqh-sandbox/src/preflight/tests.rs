//! `preflight` 状态机与 B1 证明生命周期的单元测试（A-4 / P0-8）。
//!
//! 全部用例共用同一把 `TEST_LOCK`：preflight 状态是进程级全局，
//! 任何触碰它的测试都必须串行执行。Windows 上的真实 MXC 行为探针会启动
//! ProcessContainer，因此超时按实机耗时留足（60s）。

use std::sync::Mutex;
use std::time::Instant;

use super::*;
#[cfg(windows)]
use crate::enforcement::ProbeVerdict;
use crate::{SandboxBackend, SandboxCapabilities};

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn wait_terminal_status(timeout_secs: u64) -> SandboxPreflightReport {
    let deadline = Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        let snap = status();
        let _ = SandboxCapabilities::detect();
        if matches!(
            snap.state,
            SandboxPreflightState::Completed | SandboxPreflightState::Failed
        ) {
            return snap;
        }
        assert!(
            Instant::now() < deadline,
            "preflight start/status did not finish within {timeout_secs}s (last state: {:?})",
            snap.state
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn windows_success(report: &SandboxPreflightReport) -> bool {
    cfg!(windows)
        && report.state == SandboxPreflightState::Completed
        && report.filesystem_write_enforced
        && report.effective_backend == SandboxBackend::WindowsProcessContainer
}

fn assert_proof_matches_report(report: &SandboxPreflightReport) {
    let proof = enforcement_proof();
    if windows_success(report) {
        let proof = proof.expect("a successful MXC behavioral preflight must issue a proof");
        assert_eq!(proof.backend(), SandboxBackend::WindowsProcessContainer);
        assert_eq!(proof.run_id(), report.run_id);
        assert!(proof.is_current());
        assert!(proof.holds_for(SandboxBackend::WindowsProcessContainer));
        assert!(!proof.holds_for(SandboxBackend::LinuxBubblewrap));
        assert!(proof.write_enforced());
        assert!(proof.read_enforced());
        assert_eq!(proof.network_enforced(), report.network_isolation_enforced);
        assert!(proof.issued_at_ms() > 0);
        let caps = SandboxCapabilities::detect();
        assert!(caps.filesystem_write_isolation);
        assert_eq!(caps.network_isolation, report.network_isolation_enforced);
        assert!(caps.write_isolation_proven(&proof));
    } else if cfg!(target_os = "macos")
        && report.state == SandboxPreflightState::Completed
        && report.effective_backend == SandboxBackend::MacosSeatbelt
    {
        let proof = proof.expect("a successful macOS Seatbelt preflight must issue a proof");
        assert_eq!(proof.backend(), SandboxBackend::MacosSeatbelt);
        assert_eq!(proof.run_id(), report.run_id);
        assert!(proof.is_current());
        assert!(proof.holds_for(SandboxBackend::MacosSeatbelt));
        assert!(!proof.holds_for(SandboxBackend::LinuxBubblewrap));
        assert!(proof.write_enforced());
        assert!(proof.read_enforced());
        assert_eq!(proof.network_enforced(), report.network_isolation_enforced);
        assert!(proof.issued_at_ms() > 0);
        let caps = SandboxCapabilities::detect();
        assert!(caps.filesystem_write_isolation);
        assert_eq!(caps.network_isolation, report.network_isolation_enforced);
        assert!(caps.write_isolation_proven(&proof));
    } else {
        assert!(
            proof.is_none(),
            "no proof may be issued unless a live behavioral probe passed"
        );
    }
}

#[test]
fn preflight_runs_all_steps_and_updates_cached_report() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let report = run_blocking();
    assert_eq!(report.progress_percent, 100);
    assert!(matches!(
        report.state,
        SandboxPreflightState::Completed | SandboxPreflightState::Failed
    ));
    assert!(!report.steps.is_empty());
    assert!(report.finished_at_ms.is_some());
    #[cfg(windows)]
    {
        assert_eq!(report.steps.len(), 6);
        assert_eq!(report.steps[0].id, "mxc_platform");
        assert_eq!(report.steps[1].id, "mxc_policy_shape");
        assert_eq!(report.steps[2].id, "mxc_write_isolation");
        assert_eq!(report.steps[3].id, "mxc_read_isolation");
        assert_eq!(report.steps[4].id, "mxc_network_isolation");
        assert_eq!(report.steps[5].id, "win_layered_iso_psec");
        assert_eq!(
            report.state,
            SandboxPreflightState::Completed,
            "MXC behavioral preflight must pass on the supported host; steps: {:?}",
            report.steps
        );
        for step in &report.steps[..5] {
            assert_eq!(
                step.status,
                SandboxPreflightStepStatus::Passed,
                "step {} did not pass: {} / {:?}",
                step.id,
                step.detail,
                step.remediation
            );
        }
        assert!(
            matches!(
                report.steps[5].status,
                SandboxPreflightStepStatus::Passed | SandboxPreflightStepStatus::Skipped
            ),
            "optional layered step unexpected status: {:?}",
            report.steps[5]
        );
        assert!(report.filesystem_write_enforced);
        assert!(report.network_isolation_enforced);
        assert_eq!(report.effective_backend, SandboxBackend::WindowsProcessContainer);
        let proof = enforcement_proof().expect("real probe issued proof");
        assert!(proof.write_enforced());
        assert!(proof.read_enforced());
        assert!(proof.network_enforced());
    }
    let cached = status();
    assert_eq!(cached.run_id, report.run_id);
    assert_eq!(
        cached_write_isolation_verified(),
        Some(report.filesystem_write_enforced)
    );
    assert_proof_matches_report(&report);
}

#[cfg(windows)]
#[test]
fn mxc_platform_failure_remediation_matches_the_approval_boundary() {
    let remediation = crate::mxc::preflight::MXC_PLATFORM_REMEDIATION;
    assert!(remediation.contains("不签发隔离证明"));
    assert!(remediation.contains("不会回退裸跑"));
    assert!(remediation.contains("显式提升权限"));
    assert!(!remediation.contains("只能转沙箱外审批"));
}

#[test]
fn start_and_status_do_not_deadlock_with_capability_detect() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let initial = start(false);
    assert_ne!(initial.state, SandboxPreflightState::Idle);
    let final_report = wait_terminal_status(60);
    assert_eq!(final_report.progress_percent, 100);
    assert_eq!(
        cached_write_isolation_verified(),
        Some(final_report.filesystem_write_enforced)
    );
    assert_proof_matches_report(&final_report);
    let rerun = start(true);
    assert!(matches!(
        rerun.state,
        SandboxPreflightState::Running
            | SandboxPreflightState::Completed
            | SandboxPreflightState::Failed
    ));
    let rerun_final = wait_terminal_status(60);
    assert_eq!(rerun_final.progress_percent, 100);
    assert_proof_matches_report(&rerun_final);
}

#[test]
fn spawn_failure_fails_closed_and_is_retryable() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 先跑一轮真实预检，确认 spawn 失败会撤销此前可能已签发的证明。
    let before = run_blocking();
    let before_probed = windows_success(&before)
        || (cfg!(target_os = "macos")
            && before.state == SandboxPreflightState::Completed
            && before.effective_backend == SandboxBackend::MacosSeatbelt);
    let old_proof = enforcement_proof();
    assert_eq!(old_proof.is_some(), before_probed);

    // A-4：模拟工作线程启动失败（旧实现 `spawn(...).ok()` 会永远停在 Running）。
    let failed = super::guard::start_with(true, |_run_id| {
        Err(std::io::Error::other(
            "injected preflight worker spawn failure",
        ))
    });
    assert_eq!(failed.state, SandboxPreflightState::Failed);
    assert_ne!(failed.state, SandboxPreflightState::Running);
    assert_eq!(failed.progress_percent, 100);
    assert!(!failed.filesystem_write_enforced);
    assert!(!failed.network_isolation_enforced);
    assert!(failed.finished_at_ms.is_some());
    assert!(
        failed
            .remediations
            .iter()
            .any(|entry| entry.contains("写隔离保持未验证")),
        "spawn failure must be surfaced in the report remediations: {:?}",
        failed.remediations
    );
    assert_eq!(cached_write_isolation_verified(), Some(false));
    assert!(!SandboxCapabilities::detect().filesystem_write_isolation);
    assert!(enforcement_proof().is_none());
    if let Some(old_proof) = old_proof {
        assert!(
            !old_proof.is_current(),
            "spawn failure must invalidate the earlier proof"
        );
        assert!(!old_proof.holds_for(old_proof.backend()));
    }

    // 失败状态不是终局：force 重试必须能启动新一轮并到达终态。
    let retried = start(true);
    assert_ne!(retried.state, SandboxPreflightState::Idle);
    let final_report = wait_terminal_status(60);
    assert_eq!(final_report.progress_percent, 100);
    assert_eq!(
        cached_write_isolation_verified(),
        Some(final_report.filesystem_write_enforced)
    );
    assert_proof_matches_report(&final_report);
}

#[cfg(windows)]
#[test]
fn proof_lifecycle_is_bound_to_mxc_probe_verdicts() {
    use super::guard::{finish_mxc_run, finish_run};
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // 1) Completed + 写/读验证 + 真实 MXC 后端 → 签发；network=false 如实记录。
    let ok = super::guard::start_with(true, |run_id| {
        finish_mxc_run(
            run_id,
            SandboxBackend::WindowsProcessContainer,
            ProbeVerdict {
                write_verified: true,
                read_verified: true,
                network_verified: false,
                pty_verified: false,
            },
        );
        Ok(())
    });
    assert_eq!(ok.state, SandboxPreflightState::Completed);
    assert!(ok.filesystem_write_enforced);
    assert!(!ok.network_isolation_enforced);
    let proof = enforcement_proof().expect("verified write/read issues a proof");
    assert_eq!(proof.backend(), SandboxBackend::WindowsProcessContainer);
    assert_eq!(proof.run_id(), ok.run_id);
    assert!(proof.is_current());
    assert!(proof.holds_for(SandboxBackend::WindowsProcessContainer));
    assert!(!proof.holds_for(SandboxBackend::LinuxBubblewrap));
    assert!(proof.write_enforced());
    assert!(proof.read_enforced());
    assert!(!proof.network_enforced(), "network NotVerified must stay false");
    assert!(proof.issued_at_ms() > 0);
    assert_eq!(cached_write_isolation_verified(), Some(true));
    let caps = SandboxCapabilities::detect();
    assert!(caps.filesystem_write_isolation);
    assert!(!caps.network_isolation);
    assert!(caps.write_isolation_proven(&proof));

    // 2) 新一轮一开始，旧证明（含克隆）即失效，且运行中能力保持 fail-closed。
    let during = super::guard::start_with(true, |run_id| {
        assert!(
            enforcement_proof().is_none(),
            "a Running run must not expose a proof"
        );
        assert_eq!(cached_write_isolation_verified(), None);
        assert!(!SandboxCapabilities::detect().filesystem_write_isolation);
        assert!(!proof.is_current());
        assert!(!proof.holds_for(SandboxBackend::WindowsProcessContainer));
        finish_mxc_run(
            run_id,
            SandboxBackend::WindowsProcessContainer,
            ProbeVerdict {
                write_verified: false,
                read_verified: false,
                network_verified: false,
                pty_verified: false,
            },
        );
        Ok(())
    });
    assert_eq!(during.state, SandboxPreflightState::Failed);
    assert!(enforcement_proof().is_none());
    assert!(!proof.is_current());
    assert!(!proof.holds_for(SandboxBackend::WindowsProcessContainer));

    // 3) 写维度未验证 → 不签发。
    let unverified_write = super::guard::start_with(true, |run_id| {
        finish_mxc_run(
            run_id,
            SandboxBackend::WindowsProcessContainer,
            ProbeVerdict {
                write_verified: false,
                read_verified: true,
                network_verified: true,
                pty_verified: false,
            },
        );
        Ok(())
    });
    assert_eq!(unverified_write.state, SandboxPreflightState::Failed);
    assert!(enforcement_proof().is_none());

    // 4) 读维度未验证 → 不签发。
    let unverified_read = super::guard::start_with(true, |run_id| {
        finish_mxc_run(
            run_id,
            SandboxBackend::WindowsProcessContainer,
            ProbeVerdict {
                write_verified: true,
                read_verified: false,
                network_verified: true,
                pty_verified: false,
            },
        );
        Ok(())
    });
    assert_eq!(unverified_read.state, SandboxPreflightState::Failed);
    assert!(enforcement_proof().is_none());

    // 5) 非 MXC 后端即使带着“已验证”结论也不能签发。
    let wrong_backend = super::guard::start_with(true, |run_id| {
        finish_mxc_run(
            run_id,
            SandboxBackend::LinuxBubblewrap,
            ProbeVerdict {
                write_verified: true,
                read_verified: true,
                network_verified: true,
                pty_verified: false,
            },
        );
        Ok(())
    });
    assert_eq!(wrong_backend.state, SandboxPreflightState::Failed);
    assert!(enforcement_proof().is_none());

    // 6) 旧 finish_run 注入 Completed 不得绕过 MXC 行为探针签发证明。
    let legacy = super::guard::start_with(true, |run_id| {
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::WindowsProcessContainer,
            true,
            true,
        );
        Ok(())
    });
    assert_eq!(legacy.state, SandboxPreflightState::Completed);
    assert!(
        enforcement_proof().is_none(),
        "legacy finish_run must never issue a proof"
    );
}

#[cfg(not(windows))]
#[test]
fn proof_lifecycle_is_bound_to_real_probe_outcomes() {
    use super::guard::finish_run;
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let linux = super::guard::start_with(true, |run_id| {
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::LinuxBubblewrap,
            true,
            true,
        );
        Ok(())
    });
    assert_eq!(linux.state, SandboxPreflightState::Completed);
    assert!(
        enforcement_proof().is_none(),
        "Linux capability probe must never issue a proof"
    );
}

#[test]
fn proof_covers_only_the_effective_exec_backend() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let disabled = crate::SandboxSpec::disabled();
    assert_eq!(
        crate::enforcement::effective_exec_backend(&disabled),
        None
    );
    let workspace = std::env::temp_dir();
    let mut spec = crate::SandboxSpec::workspace_write(workspace);
    spec.backend = SandboxBackend::Auto;

    #[cfg(windows)]
    {
        use super::guard::finish_mxc_run;
        use super::guard::finish_run;
        let ok = super::guard::start_with(true, |run_id| {
            finish_mxc_run(
                run_id,
                SandboxBackend::WindowsProcessContainer,
                ProbeVerdict {
                    write_verified: true,
                    read_verified: true,
                    network_verified: true,
                    pty_verified: false,
                },
            );
            Ok(())
        });
        assert_eq!(ok.state, SandboxPreflightState::Completed);
        let proof = enforcement_proof().expect("injected completed probed run issues a proof");
        assert_eq!(proof.backend(), SandboxBackend::WindowsProcessContainer);

        // Auto 在 Windows 解析为 MXC ProcessContainer → 覆盖。
        assert_eq!(
            crate::enforcement::effective_exec_backend(&spec),
            Some(SandboxBackend::WindowsProcessContainer)
        );
        assert!(proof.covers_exec(&spec));

        // 显式 WindowsProcessContainer → 覆盖。
        let mut explicit = spec.clone();
        explicit.backend = SandboxBackend::WindowsProcessContainer;
        assert_eq!(
            crate::enforcement::effective_exec_backend(&explicit),
            Some(SandboxBackend::WindowsProcessContainer)
        );
        assert!(proof.covers_exec(&explicit));

        // 非 Windows 后端 / 裸后端 → 不覆盖、不解析为有效后端。
        for backend in [
            SandboxBackend::LinuxBubblewrap,
            SandboxBackend::LinuxLandlockSeccomp,
            SandboxBackend::ProcessHardening,
            SandboxBackend::None,
        ] {
            let mut wrong = spec.clone();
            wrong.backend = backend;
            assert_eq!(crate::enforcement::effective_exec_backend(&wrong), None);
            assert!(!proof.covers_exec(&wrong));
        }

        // 未启用：哪怕“bundle 里写着 backend”，也绝不算在沙箱内执行。
        assert!(!proof.covers_exec(&disabled));

        // 新一轮 preflight 开始后，旧证明（含此前的克隆）对任何 spec 都不再覆盖。
        let _ = super::guard::start_with(true, |run_id| {
            assert!(!proof.is_current());
            assert!(!proof.covers_exec(&spec));
            finish_run(
                run_id,
                SandboxPreflightState::Failed,
                SandboxBackend::None,
                false,
                false,
            );
            Ok(())
        });
        assert!(enforcement_proof().is_none());
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        assert!(enforcement_proof().is_none());
        let _ = &mut spec;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = &mut spec;
    }
}

#[test]
fn auto_preflight_skips_non_interactive_and_runs_idempotently_when_interactive() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // Non-interactive (e.g. Session 0) must not start preflight or spawn a worker.
    let mut spawned = 0usize;
    let skipped = super::guard::start_auto_if_interactive_with(false, |_run_id| {
        spawned += 1;
        Ok(())
    });
    assert!(skipped.is_none(), "non-interactive session must skip auto preflight");
    assert_eq!(spawned, 0);

    // Interactive cold start launches once when Idle (or resets after forced failure).
    let _ = super::guard::start_with(true, |run_id| {
        super::guard::finish_run(
            run_id,
            SandboxPreflightState::Failed,
            SandboxBackend::None,
            false,
            false,
        );
        Ok(())
    });
    // Non-forced auto preflight after a terminal state must not restart (idempotent).
    let reused = super::guard::start_auto_if_interactive_with(true, |_run_id| {
        spawned += 1;
        Ok(())
    })
    .expect("interactive session returns report");
    assert_eq!(reused.state, SandboxPreflightState::Failed);
    assert_eq!(spawned, 0, "non-forced auto preflight must reuse terminal snapshot");
}
