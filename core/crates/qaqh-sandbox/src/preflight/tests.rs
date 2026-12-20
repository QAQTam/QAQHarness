//! `preflight` 状态机与 B1 证明生命周期的单元测试（A-4 / P0-8）。
//!
//! 全部用例共用同一把 `TEST_LOCK`：preflight 状态是进程级全局，
//! 任何触碰它的测试都必须串行执行。

use std::sync::Mutex;
use std::time::Instant;

use super::*;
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

fn assert_proof_matches_report(report: &SandboxPreflightReport) {
    let proof = enforcement_proof();
    let expect = report.state == SandboxPreflightState::Completed
        && report.filesystem_write_enforced
        && matches!(
            report.effective_backend,
            SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect
        );
    if expect {
        let proof = proof.expect("a successful probed preflight must issue a proof");
        assert_eq!(proof.backend(), report.effective_backend);
        assert_eq!(proof.run_id(), report.run_id);
        assert!(proof.is_current());
        assert!(proof.holds_for(report.effective_backend));
        assert!(!proof.holds_for(SandboxBackend::LinuxBubblewrap));
        let caps = SandboxCapabilities::detect();
        assert!(caps.filesystem_write_isolation);
        assert!(caps.write_isolation_proven(&proof));
    } else {
        assert!(
            proof.is_none(),
            "no proof may be issued unless a live write probe passed"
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
        assert_eq!(report.steps.len(), 5);
        assert_eq!(report.steps[0].id, "token_elevation");
        assert_eq!(report.steps[1].id, "restricted_token");
        assert_eq!(report.steps[2].id, "dacl_write_isolation");
        assert_eq!(report.steps[3].id, "deny_carveout");
        assert_eq!(report.steps[4].id, "projfs_redirect");
        if !report.elevated {
            assert!(report.filesystem_write_enforced);
            assert!(matches!(
                report.effective_backend,
                SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect
            ));
        }
    }
    let cached = status();
    assert_eq!(cached.run_id, report.run_id);
    assert_eq!(
        cached_write_isolation_verified(),
        Some(report.filesystem_write_enforced)
    );
    assert_proof_matches_report(&report);
}

#[test]
fn start_and_status_do_not_deadlock_with_capability_detect() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let initial = start(false);
    assert_ne!(initial.state, SandboxPreflightState::Idle);
    let final_report = wait_terminal_status(15);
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
    let rerun_final = wait_terminal_status(15);
    assert_eq!(rerun_final.progress_percent, 100);
    assert_proof_matches_report(&rerun_final);
}

#[test]
fn spawn_failure_fails_closed_and_is_retryable() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 先跑一轮真实预检，确认 spawn 失败会撤销此前可能已签发的证明。
    let before = run_blocking();
    let before_probed = before.state == SandboxPreflightState::Completed
        && before.filesystem_write_enforced
        && matches!(
            before.effective_backend,
            SandboxBackend::WindowsToken | SandboxBackend::WindowsRedirect
        );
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
    let final_report = wait_terminal_status(15);
    assert_eq!(final_report.progress_percent, 100);
    assert_eq!(
        cached_write_isolation_verified(),
        Some(final_report.filesystem_write_enforced)
    );
    assert_proof_matches_report(&final_report);
}

#[test]
fn proof_lifecycle_is_bound_to_real_probe_outcomes() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    // 1) Completed + 写隔离实测通过 + 真实探针后端 → 签发，且只覆盖该后端。
    let ok = super::guard::start_with(true, |run_id| {
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::WindowsToken,
            true,
            false,
        );
        Ok(())
    });
    assert_eq!(ok.state, SandboxPreflightState::Completed);
    let proof = enforcement_proof().expect("a successful probed run must issue a proof");
    assert_eq!(proof.backend(), SandboxBackend::WindowsToken);
    assert_eq!(proof.run_id(), ok.run_id);
    assert!(proof.is_current());
    assert!(proof.holds_for(SandboxBackend::WindowsToken));
    assert!(!proof.holds_for(SandboxBackend::WindowsRedirect));
    assert_eq!(cached_write_isolation_verified(), Some(true));

    // 2) 新一轮一开始，旧证明（含克隆）即失效，且运行中能力保持 fail-closed。
    let during = super::guard::start_with(true, |run_id| {
        assert!(
            enforcement_proof().is_none(),
            "a Running run must not expose a proof"
        );
        assert_eq!(cached_write_isolation_verified(), None);
        assert!(!SandboxCapabilities::detect().filesystem_write_isolation);
        assert!(!proof.is_current());
        assert!(!proof.holds_for(SandboxBackend::WindowsToken));
        finish_run(
            run_id,
            SandboxPreflightState::Failed,
            SandboxBackend::None,
            false,
            false,
        );
        Ok(())
    });
    assert_eq!(during.state, SandboxPreflightState::Failed);
    assert!(enforcement_proof().is_none());
    assert!(!proof.is_current());
    assert!(!proof.holds_for(SandboxBackend::WindowsToken));

    // 3) Completed 但写隔离未强制 → 不签发。
    let unenforced = super::guard::start_with(true, |run_id| {
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::WindowsToken,
            false,
            false,
        );
        Ok(())
    });
    assert_eq!(unenforced.state, SandboxPreflightState::Completed);
    assert!(enforcement_proof().is_none());

    // 4) 缓存为真也不等于证明：Linux 后端目前只做能力探测，不签发。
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
    assert_eq!(cached_write_isolation_verified(), Some(true));
    assert!(
        enforcement_proof().is_none(),
        "capability cache must never substitute for a proof"
    );
}

/// B2 消费方式（A1）：证明只覆盖“本次 exec 通过 `spec` 实际会生效的后端”；
/// `spec.enabled == false`、后端解析失败或解析为裸跑时一律不覆盖。
#[test]
fn proof_covers_only_the_effective_exec_backend() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ok = super::guard::start_with(true, |run_id| {
        finish_run(
            run_id,
            SandboxPreflightState::Completed,
            SandboxBackend::WindowsToken,
            true,
            false,
        );
        Ok(())
    });
    assert_eq!(ok.state, SandboxPreflightState::Completed);
    let proof = enforcement_proof().expect("injected completed probed run issues a proof");
    assert_eq!(proof.backend(), SandboxBackend::WindowsToken);

    // 未启用：哪怕“bundle 里写着 backend”，也绝不算在沙箱内执行。
    let disabled = crate::SandboxSpec::disabled();
    assert!(!proof.covers_exec(&disabled));
    assert_eq!(
        crate::enforcement::effective_exec_backend(&disabled),
        None
    );

    let workspace = std::env::temp_dir();
    let mut token_spec = crate::SandboxSpec::workspace_write(workspace);
    token_spec.backend = SandboxBackend::WindowsToken;

    #[cfg(windows)]
    {
        // 显式 WindowsToken：解析结果与证明后端一致 → 覆盖。
        assert_eq!(
            crate::enforcement::effective_exec_backend(&token_spec),
            Some(SandboxBackend::WindowsToken)
        );
        assert!(proof.covers_exec(&token_spec));

        // 后端不一致 → 不覆盖。
        let mut redirect_spec = token_spec.clone();
        redirect_spec.backend = SandboxBackend::WindowsRedirect;
        assert!(!proof.covers_exec(&redirect_spec));

        // 解析不到隔离后端（None）→ 不覆盖。
        let mut bare_spec = token_spec.clone();
        bare_spec.backend = SandboxBackend::None;
        assert_eq!(crate::enforcement::effective_exec_backend(&bare_spec), None);
        assert!(!proof.covers_exec(&bare_spec));
    }

    #[cfg(not(windows))]
    {
        // 非 Windows 上注入的 WindowsToken 证明不会覆盖实际解析出的其他后端。
        assert!(!proof.covers_exec(&token_spec));
    }

    // 新一轮 preflight 开始后，旧证明（含此前的克隆）对任何 spec 都不再覆盖。
    let _ = super::guard::start_with(true, |run_id| {
        assert!(!proof.is_current());
        assert!(!proof.covers_exec(&token_spec));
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
