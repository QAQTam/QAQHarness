#[cfg(target_os = "linux")]
#[path = "integration/linux_pty_sandbox.rs"]
mod linux_pty_sandbox;

#[cfg(unix)]
#[path = "integration/process_registry_pty.rs"]
mod process_registry_pty;

#[path = "integration/process_registry_tombstone.rs"]
mod process_registry_tombstone;
