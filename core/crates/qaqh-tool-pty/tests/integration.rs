#[path = "integration/terminal_geometry.rs"]
mod terminal_geometry;

#[cfg(unix)]
#[path = "integration/unix_sessions.rs"]
mod unix_sessions;

#[cfg(windows)]
#[path = "integration/windows_sessions.rs"]
mod windows_sessions;
