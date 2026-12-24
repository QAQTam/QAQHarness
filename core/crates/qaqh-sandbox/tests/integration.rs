// Windows legacy integration suites were physically removed with the old
// backend (ADR-0080). The Linux integration path is frozen and kept as-is; the
// Windows MXC behavior suite lives in `tests/mxc_windows.rs`.

#[cfg(target_os = "linux")]
#[path = "integration/linux_sandbox.rs"]
mod linux_sandbox;

#[cfg(target_os = "linux")]
#[path = "integration/linux_fs_worker.rs"]
mod linux_fs_worker;

#[cfg(target_os = "macos")]
#[path = "integration/macos_sandbox.rs"]
mod macos_sandbox;
