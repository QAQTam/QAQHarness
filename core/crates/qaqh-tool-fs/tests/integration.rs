#[path = "integration/apply_patch_engine_scenarios.rs"]
mod apply_patch_engine_scenarios;

#[path = "integration/codex_apply_patch_conformance.rs"]
mod codex_apply_patch_conformance;

#[cfg(target_os = "linux")]
#[path = "integration/linux_fs_tool_sandbox.rs"]
mod linux_fs_tool_sandbox;
