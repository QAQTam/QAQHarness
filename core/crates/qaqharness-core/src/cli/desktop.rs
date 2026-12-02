use std::path::{Path, PathBuf};
use std::process::Command;

pub fn executable_name() -> &'static str {
    if cfg!(windows) { "qaqh-gpui.exe" } else { "qaqh-gpui" }
}

pub fn locate() -> Result<PathBuf, String> {
    let name = executable_name();
    let current = std::env::current_exe().map_err(|error| format!("locate qaqh: {error}"))?;
    let Some(directory) = current.parent() else {
        return Err(format!("qaqh binary has no parent directory: {current:?}"));
    };
    for candidate in [directory.join(name), directory.join("resources").join(name)] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(root) = std::env::var_os("QAQH_GPUI_DIR") {
        let candidate = PathBuf::from(root).join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "desktop binary `{name}` not found next to {} (looked for {} and resources/{})",
        current.display(),
        directory.join(name).display(),
        name
    ))
}

pub fn run(args: &[String]) -> i32 {
    let binary = match locate() {
        Ok(binary) => binary,
        Err(error) => {
            eprintln!("qaqh: {error}");
            return 1;
        }
    };
    match spawn_detached(&binary, args) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!(
                "qaqh: failed to launch {}: {error}",
                binary.display()
            );
            1
        }
    }
}

fn spawn_detached(binary: &Path, args: &[String]) -> Result<(), String> {
    let mut command = Command::new(binary);
    command.args(args);
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    configure_detached(&mut command);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(windows)]
fn configure_detached(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn configure_detached(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}