#[path = "integration/apply_patch_engine_scenarios.rs"]
mod apply_patch_engine_scenarios;

#[path = "integration/apply_patch_safety.rs"]
mod apply_patch_safety;

#[path = "integration/audit_fail_closed.rs"]
mod audit_fail_closed;

#[path = "integration/audit_ledger.rs"]
mod audit_ledger;

#[path = "integration/cjk_integration.rs"]
mod cjk_integration;

#[path = "integration/codex_apply_patch_conformance.rs"]
mod codex_apply_patch_conformance;

#[path = "integration/concurrent_read.rs"]
mod concurrent_read;

#[cfg(target_os = "linux")]
#[path = "integration/linux_pty_sandbox.rs"]
mod linux_pty_sandbox;

#[cfg(target_os = "linux")]
#[path = "integration/linux_fs_tool_sandbox.rs"]
mod linux_fs_tool_sandbox;

#[path = "integration/p22a_normalize_lexically_parity.rs"]
mod p22a_normalize_lexically_parity;

#[path = "integration/permission_level_fail_closed.rs"]
mod permission_level_fail_closed;

#[path = "integration/permission_level_fail_closed_from_config.rs"]
mod permission_level_fail_closed_from_config;

#[cfg(unix)]
#[path = "integration/process_registry_pty.rs"]
mod process_registry_pty;

#[path = "integration/process_registry_tombstone.rs"]
mod process_registry_tombstone;

#[path = "integration/registration_surface.rs"]
mod registration_surface;

#[path = "integration/terminal_geometry.rs"]
mod terminal_geometry;

#[path = "integration/trusted_folder_subtree.rs"]
mod trusted_folder_subtree;

#[cfg(unix)]
#[path = "integration/unix_sessions.rs"]
mod unix_sessions;

#[cfg(windows)]
#[path = "integration/windows_sessions.rs"]
mod windows_sessions;

#[path = "integration/sandbox_pkg_a_self_admin.rs"]
mod sandbox_pkg_a_self_admin;
