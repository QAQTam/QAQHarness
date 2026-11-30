
use std::path::{Path, PathBuf};

use super::shell::PS_UTF8_PREAMBLE;

const SHADOWED_ALIASES: &[&str] = &[
    "ls", "cp", "mv", "rm", "cat", "echo", "pwd", "sleep", "kill",
];

const SHADOWED_FUNCTIONS: &[&str] = &["mkdir"];

pub(crate) fn detect_coreutils_bin() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let mut roots = Vec::new();
    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(program_files).join("coreutils"));
    }

    roots.push(PathBuf::from(r"C:\Program Files\coreutils"));
    let ls = roots
        .iter()
        .map(|root| root.join("bin").join("ls.exe"))
        .find(|ls| ls.is_file())?;
    ls.parent().map(Path::to_path_buf)
}

pub(crate) fn pwsh_script_prefix(coreutils_bin: Option<&Path>) -> String {
    let Some(dir) = coreutils_bin else {
        return PS_UTF8_PREAMBLE.to_string();
    };
    let aliases = SHADOWED_ALIASES
        .iter()
        .map(|alias| format!("Alias:{alias}"))
        .collect::<Vec<_>>()
        .join(",");
    let functions = SHADOWED_FUNCTIONS
        .iter()
        .map(|function| format!("Function:{function}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{PS_UTF8_PREAMBLE}\n\
         $env:PATH = '{dir};' + $env:PATH\n\
         Remove-Item -Force -ErrorAction Ignore {aliases}\n\
         Remove-Item -Force -ErrorAction Ignore {functions}",
        dir = dir.display()
    )
}
