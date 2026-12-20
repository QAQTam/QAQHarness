//! A-4（P0-8 / B1）反证：能力报告与隔离证明的 fail-closed 行为。
//!
//! 本文件只含一个测试，独立测试进程中 preflight 全局状态处于初始值，
//! 因此“尚未运行 preflight”的断言不会被其他测试触发的预检污染。

#![cfg(windows)]

use qaqh_sandbox::{Platform, SandboxCapabilities};

#[test]
fn windows_capabilities_do_not_claim_write_isolation_before_preflight() {
    let caps = SandboxCapabilities::detect();
    assert_eq!(caps.platform, Platform::Windows);
    assert!(
        !caps.filesystem_write_isolation,
        "未运行 preflight 时写隔离必须报告为未验证，实际为 true（detail: {}）",
        caps.detail
    );
    assert_eq!(
        qaqh_sandbox::preflight::cached_write_isolation_verified(),
        None,
        "本进程尚未运行 preflight，缓存不得声称已验证"
    );
}
