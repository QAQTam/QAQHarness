//! Reviewed read-only toolchain grants for Windows MXC executions (ADR-0080 §3).
//!
//! Only well-known toolchain locations are granted read-only, and only when
//! they exist as real (non-symlink) files/directories:
//! - PowerShell 7 (unpackaged Program Files installer only; MXC refuses to
//!   launch MSIX packaged apps inside the container),
//! - Node.js (`Program Files\nodejs`, NVM symlink, `%APPDATA%\npm`),
//! - Cargo / Rustup (`bin`, `registry`, `git`, `toolchains`, config files;
//!   Cargo credential files are deliberately NOT granted),
//! - Git for Windows install directory and the user's `.gitconfig` file,
//! - the host's Niubash/uutils shim directory (needed for `bash`/`git`).
//!
//! Credential directories (`~/.ssh`, `~/.aws`, browser profiles, ...) are
//! never granted; the MXC planner additionally rejects any grant overlapping
//! its protected credential manifest.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) struct ReviewedToolchain {
    readonly_paths: Vec<PathBuf>,
    path_dirs: Vec<PathBuf>,
    env: Vec<(String, String)>,
    /// Unpackaged `pwsh.exe` usable inside MXC ProcessContainer (if installed).
    pwsh_program: Option<PathBuf>,
}

impl ReviewedToolchain {
    pub(crate) fn readonly_paths(&self) -> &[PathBuf] {
        &self.readonly_paths
    }

    pub(crate) fn path_dirs(&self) -> &[PathBuf] {
        &self.path_dirs
    }

    pub(crate) fn env(&self) -> &[(String, String)] {
        &self.env
    }

    pub(crate) fn pwsh_program(&self) -> Option<&Path> {
        self.pwsh_program.as_deref()
    }
}

pub(crate) fn resolve_from_host() -> ReviewedToolchain {
    resolve(|name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

/// Resolve the reviewed grants. `lookup` receives environment variable names
/// and follows Windows case-insensitive semantics.
pub(crate) fn resolve<F>(lookup: F) -> ReviewedToolchain
where
    F: Fn(&str) -> Option<String>,
{
    let profile = lookup("USERPROFILE");
    let local = lookup("LOCALAPPDATA");
    let roaming = lookup("APPDATA");
    let program_files = lookup("ProgramFiles");
    let program_files_x86 = lookup("ProgramFiles(x86)");
    let host_path: Vec<String> = std::env::var_os("PATH")
        .map(|value| {
            std::env::split_paths(&value)
                .map(|dir| normalize(&dir.to_string_lossy()))
                .collect()
        })
        .unwrap_or_default();

    let mut builder = Builder::default();

    // ---- PowerShell 7 -----------------------------------------------------
    // Only unpackaged installs are usable: MXC refuses to launch MSIX packaged
    // apps inside the container, and the host PATH often resolves `pwsh` to
    // the packaged WindowsApps alias. `sandbox_argv` maps such argv[0] to this
    // reviewed unpackaged program. Supports both machine-wide Program Files
    // and per-user `%LOCALAPPDATA%\Programs\PowerShell\7` (standard unpackaged
    // zip location for PowerShell 7.7+ which no longer ships an MSI).
    let mut pwsh_candidates: Vec<PathBuf> = Vec::new();
    if let Some(pf) = program_files.as_deref() {
        for sub in [r"PowerShell\7", r"PowerShell\7-preview"] {
            pwsh_candidates.push(Path::new(pf).join(sub));
        }
    }
    if let Some(local) = local.as_deref() {
        for sub in [r"Programs\PowerShell\7", r"Programs\PowerShell\7-preview"] {
            pwsh_candidates.push(Path::new(local).join(sub));
        }
    }
    for dir in pwsh_candidates {
        if dir.join("pwsh.exe").is_file() && builder.grant_dir(&dir) {
            builder.path_dir(&dir);
            if builder.pwsh_program.is_none() {
                builder.pwsh_program = Some(dir.join("pwsh.exe"));
            }
        }
    }

    // ---- Node.js ----------------------------------------------------------
    for pf in [program_files.as_deref(), program_files_x86.as_deref()]
        .into_iter()
        .flatten()
    {
        let dir = Path::new(pf).join("nodejs");
        if dir.join("node.exe").is_file() {
            builder.grant_dir(&dir);
            builder.path_dir(&dir);
        }
    }
    if let Some(symlink) = lookup("NVM_SYMLINK").map(PathBuf::from)
        && symlink.join("node.exe").is_file()
    {
        builder.grant_dir(&symlink);
        builder.path_dir(&symlink);
    }
    if let Some(roaming) = roaming.as_deref() {
        let npm = Path::new(roaming).join("npm");
        if npm.is_dir() && builder.grant_dir(&npm) {
            builder.path_dir(&npm);
        }
    }

    // ---- Cargo / Rustup ---------------------------------------------------
    let cargo_home = lookup("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| profile.as_deref().map(|home| Path::new(home).join(".cargo")));
    if let Some(home) = cargo_home.filter(|path| path.is_dir()) {
        builder.env("CARGO_HOME", &home);
        let bin = home.join("bin");
        if builder.grant_dir(&bin) {
            builder.path_dir(&bin);
        }
        for sub in ["registry", "git"] {
            builder.grant_dir(&home.join(sub));
        }
        // Only the non-secret configuration file; credentials.toml is never granted.
        builder.grant_file(&home.join("config.toml"));
    }
    let rustup_home = lookup("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| profile.as_deref().map(|home| Path::new(home).join(".rustup")));
    if let Some(home) = rustup_home.filter(|path| path.is_dir()) {
        builder.env("RUSTUP_HOME", &home);
        for sub in ["toolchains", "update-hashes"] {
            builder.grant_dir(&home.join(sub));
        }
        builder.grant_file(&home.join("settings.toml"));
        let bin = home.join("bin");
        if builder.grant_dir(&bin) {
            builder.path_dir(&bin);
        }
    }

    // ---- Git for Windows --------------------------------------------------
    let mut git_roots: Vec<PathBuf> = Vec::new();
    for pf in [program_files.as_deref(), program_files_x86.as_deref()]
        .into_iter()
        .flatten()
    {
        git_roots.push(Path::new(pf).join("Git"));
    }
    if let Some(local) = local.as_deref() {
        git_roots.push(Path::new(local).join(r"Programs\Git"));
    }
    for root in git_roots {
        if root.join(r"cmd\git.exe").is_file() || root.join(r"bin\git.exe").is_file() {
            if builder.grant_dir(&root) {
                for sub in ["cmd", "bin"] {
                    let dir = root.join(sub);
                    if dir.is_dir() {
                        builder.path_dir(&dir);
                    }
                }
            }
        }
    }

    // ---- Niubash / uutils shim -------------------------------------------
    if let Some(local) = local.as_deref() {
        let root = Path::new(local).join(r"Programs\Niubash\winuxcmd");
        if (root.join(r"usr\bin\bash.exe").is_file() || root.join(r"usr\bin\git.exe").is_file())
            && builder.grant_dir(&root)
        {
            for sub in [r"usr\local\bin", r"usr\bin", "bin"] {
                let dir = root.join(sub);
                if dir.is_dir() {
                    builder.path_dir(&dir);
                }
            }
            builder.path_dir(&root);
        }
    }

    // ---- Python (standard unpackaged installations only) ------------------
    let mut python_bases: Vec<PathBuf> = Vec::new();
    for pf in [program_files.as_deref(), program_files_x86.as_deref()]
        .into_iter()
        .flatten()
    {
        python_bases.push(PathBuf::from(pf));
    }
    if let Some(local) = local.as_deref() {
        python_bases.push(Path::new(local).join(r"Programs\Python"));
    }
    for base in python_bases {
        if let Ok(entries) = std::fs::read_dir(&base) {
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.to_ascii_lowercase().starts_with("python"))
                })
                .collect();
            dirs.sort();
            for dir in dirs {
                if dir.join("python.exe").is_file() && builder.grant_dir(&dir) {
                    builder.path_dir(&dir);
                    let scripts = dir.join("Scripts");
                    if scripts.is_dir() {
                        builder.path_dir(&scripts);
                    }
                }
            }
        }
    }

    // ---- Git user config (single reviewed file, never credentials) --------
    let mut git_config: Option<PathBuf> = None;
    if let Some(profile) = profile.as_deref() {
        let candidate = Path::new(profile).join(".gitconfig");
        if builder.grant_file(&candidate) {
            git_config = Some(candidate);
        }
    }
    if git_config.is_none()
        && let Some(roaming) = roaming.as_deref()
    {
        let candidate = Path::new(roaming).join(r"Git\config");
        if builder.grant_file(&candidate) {
            git_config = Some(candidate);
        }
    }
    if let Some(config) = git_config {
        builder.env("GIT_CONFIG_GLOBAL", &config);
    }

    // ---- Configured custom shell binaries (exec.shell_paths) --------------
    for configured in super::shell::configured_shell_paths() {
        let exe = Path::new(&configured);
        if exe.is_absolute()
            && exe.is_file()
            && let Some(parent) = exe.parent()
        {
            builder.grant_dir(parent);
        }
    }

    builder.finish(&host_path)
}

/// Lowercase, backslash-separated comparison key without a trailing separator.
fn normalize(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    trimmed.replace('/', "\\").to_ascii_lowercase()
}

#[derive(Default)]
struct Builder {
    grants: Vec<PathBuf>,
    seen_grants: HashSet<String>,
    path_dirs: Vec<PathBuf>,
    seen_path_dirs: HashSet<String>,
    env: Vec<(String, String)>,
    pwsh_program: Option<PathBuf>,
}

impl Builder {
    fn grant_dir(&mut self, dir: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
        let key = normalize(&dir.to_string_lossy());
        if self.seen_grants.insert(key) {
            self.grants.push(dir.to_path_buf());
        }
        true
    }

    fn grant_file(&mut self, file: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(file) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return false;
        }
        let key = normalize(&file.to_string_lossy());
        if self.seen_grants.insert(key) {
            self.grants.push(file.to_path_buf());
        }
        true
    }

    fn path_dir(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        let key = normalize(&dir.to_string_lossy());
        if self.seen_path_dirs.insert(key) {
            self.path_dirs.push(dir.to_path_buf());
        }
    }

    fn env(&mut self, key: &str, value: &Path) {
        self.env
            .push((key.to_owned(), value.to_string_lossy().into_owned()));
    }

    fn finish(mut self, host_path: &[String]) -> ReviewedToolchain {
        // Keep the host PATH order for reviewed dirs so in-sandbox resolution
        // matches the host (e.g. MSIX pwsh before a Program Files install).
        self.path_dirs.sort_by_key(|dir| {
            let key = normalize(&dir.to_string_lossy());
            host_path
                .iter()
                .position(|entry| *entry == key)
                .unwrap_or(usize::MAX)
        });
        ReviewedToolchain {
            readonly_paths: self.grants,
            path_dirs: self.path_dirs,
            env: self.env,
            pwsh_program: self.pwsh_program,
        }
    }
}
