use std::path::{Path, PathBuf};
use std::process::Command;

pub fn executable_name() -> &'static str {
    if cfg!(windows) { "qaqh-tui.exe" } else { "qaqh-tui" }
}

pub fn locate() -> Result<PathBuf, String> {
    let name = executable_name();
    let current = std::env::current_exe().map_err(|error| format!("locate qaqh: {error}"))?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(parent) = current.parent() {
        dirs.push(parent.to_path_buf());
    }
    if let Ok(canonical) = current.canonicalize()
        && let Some(parent) = canonical.parent()
        && !dirs.iter().any(|existing| existing == parent)
    {
        dirs.push(parent.to_path_buf());
    }
    if dirs.is_empty() {
        return Err(format!("qaqh binary has no parent directory: {current:?}"));
    }
    for directory in &dirs {
        for candidate in [directory.join(name), directory.join("resources").join(name)] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(root) = std::env::var_os("QAQH_TUI_DIR")
        && !root.is_empty()
    {
        let candidate = PathBuf::from(root).join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let searched = dirs
        .iter()
        .map(|directory| directory.join(name).display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "TUI binary `{name}` not found next to {} (looked for {searched} and resources/{name}; set QAQH_TUI_DIR to override)",
        current.display(),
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
    match exec_foreground(&binary, args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("qaqh: failed to launch {}: {error}", binary.display());
            1
        }
    }
}

#[cfg(unix)]
fn exec_foreground(binary: &Path, args: &[String]) -> Result<i32, String> {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new(binary);
    command.args(args);
    let error = command.exec();
    Err(error.to_string())
}

#[cfg(not(unix))]
fn exec_foreground(binary: &Path, args: &[String]) -> Result<i32, String> {
    let mut command = Command::new(binary);
    command.args(args);
    let status = command.status().map_err(|error| error.to_string())?;
    Ok(status.code().unwrap_or(1))
}
