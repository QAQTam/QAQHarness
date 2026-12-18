#[cfg(windows)]
#[path = "integration/appcontainer.rs"]
mod appcontainer;

#[cfg(windows)]
#[path = "integration/escape_probe.rs"]
mod escape_probe;

#[cfg(windows)]
#[path = "integration/hardening.rs"]
mod hardening;

#[cfg(target_os = "linux")]
#[path = "integration/linux_sandbox.rs"]
mod linux_sandbox;

#[cfg(windows)]
#[path = "integration/projfs.rs"]
mod projfs;

#[cfg(windows)]
#[path = "integration/redirect.rs"]
mod redirect;

#[cfg(windows)]
#[path = "integration/registry.rs"]
mod registry;

#[cfg(windows)]
#[path = "integration/spike.rs"]
mod spike;
