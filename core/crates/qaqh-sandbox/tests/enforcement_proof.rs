//! A-4（P0-8 / B1）反证：能力报告与隔离证明的 fail-closed 行为。
//!
//! 本文件只含一个测试，独立测试进程中 preflight 全局状态处于初始值，
//! 因此“尚未运行 preflight”的断言不会被其他测试触发的预检污染。

#![cfg(windows)]

use qaqh_sandbox::{Platform, SandboxBackend, SandboxCapabilities};

#[test]
fn windows_capabilities_do_not_claim_write_isolation_before_preflight() {
    let caps = SandboxCapabilities::detect();
    assert_eq!(caps.platform, Platform::Windows);
    assert_eq!(caps.backend, SandboxBackend::WindowsProcessContainer);
    assert!(
        !caps.filesystem_write_isolation,
        "未运行 preflight 时写隔离必须报告为未验证，实际为 true（detail: {}）",
        caps.detail
    );
    assert!(
        !caps.network_isolation,
        "未运行 preflight 时网络隔离必须报告为未验证，实际为 true（detail: {}）",
        caps.detail
    );
    assert_eq!(
        qaqh_sandbox::preflight::cached_write_isolation_verified(),
        None,
        "本进程尚未运行 preflight，缓存不得声称已验证"
    );
    let proof = qaqh_sandbox::preflight::enforcement_proof();
    assert!(proof.is_none(), "未运行 preflight 不得存在证明");
    // B10: querying status must not secretly start preflight.
    let idle = qaqh_sandbox::preflight::status();
    assert_eq!(
        idle.state,
        qaqh_sandbox::preflight::SandboxPreflightState::Idle
    );
    assert!(!idle.filesystem_write_enforced);
    assert!(!idle.network_isolation_enforced);
    assert_eq!(qaqh_sandbox::preflight::status().run_id, "preflight_0");
    assert!(qaqh_sandbox::preflight::enforcement_proof().is_none());
    assert!(!qaqh_sandbox::exec_backend_enforces_write_isolation(
        &qaqh_sandbox::SandboxSpec::workspace_write(std::env::temp_dir())
    ));
}
