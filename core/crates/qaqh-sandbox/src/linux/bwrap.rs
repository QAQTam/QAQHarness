//! Hardened Bubblewrap (`bwrap`) policy builder for Linux (B3 / B4 / P1-1 / P1-2).
//!
//! Design invariants:
//! - Always resolves `bwrap` to a trusted absolute path (never bare `"bwrap"`).
//! - Builds a minimal read-only root view (no `--ro-bind / /`).
//! - Uses `--die-with-parent`, `--unshare-all`, `--new-session`, and `--clearenv`.
//! - Applies B4 single-source `TOP_LEVEL_PROTECTED`, Unix `CREDENTIAL_PROTECTED`
//!   (when nested under any bound root), `deny_write_paths`, and `writable_files`
//!   with placeholder mountpoints so protection never depends on prior existence.
//! - Always chains into `qaqh-sandbox-exec` inside `bwrap` so `RLIMIT_CORE=0`,
//!   `RLIMIT_NOFILE`, Landlock, and strict seccomp enforce alongside namespaces
//!   for both direct and PTY executions.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::path_policy::VerifiedAbsPath;
use crate::protected_paths::{CredentialBases, ProtectedKind, TOP_LEVEL_PROTECTED};
use crate::{HELPER_PTY_SUBCOMMAND, HELPER_SUBCOMMAND, NetworkPolicy, SandboxSpec};

const TRUSTED_BWRAP_PATHS: &[&str] = &["/usr/bin/bwrap", "/bin/bwrap"];

static BWRAP_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
static EMPTY_RO_DIR: OnceLock<Result<tempfile::TempDir, String>> = OnceLock::new();

/// Resolve `bwrap` from trusted absolute system paths only (never PATH lookup).
pub(crate) fn trusted_bwrap_path() -> Option<&'static Path> {
    BWRAP_PATH
        .get_or_init(|| {
            TRUSTED_BWRAP_PATHS.iter().find_map(|candidate| {
                let path = Path::new(candidate);
                let meta = std::fs::symlink_metadata(path).ok()?;
                if meta.file_type().is_file() && (meta.permissions().mode() & 0o111 != 0) {
                    Some(path.to_path_buf())
                } else {
                    None
                }
            })
        })
        .as_deref()
}

fn empty_ro_placeholder_dir() -> Result<&'static Path, String> {
    let entry = EMPTY_RO_DIR.get_or_init(|| {
        let dir = tempfile::Builder::new()
            .prefix("qaqh-sbx-empty-")
            .tempdir()
            .map_err(|error| format!("create empty read-only placeholder dir: {error}"))?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555))
            .map_err(|error| format!("chmod empty placeholder dir: {error}"))?;
        Ok(dir)
    });
    entry.as_ref().map(|dir| dir.path()).map_err(Clone::clone)
}

pub(crate) fn push_minimal_system_root(args: &mut Vec<String>) -> Result<(), String> {
    // /usr is always mounted read-only.
    let usr = Path::new("/usr");
    if !usr.is_dir() {
        return Err("host /usr directory is missing".into());
    }
    args.extend(["--ro-bind".into(), "/usr".into(), "/usr".into()]);

    // Handle both merged-/usr symlinks and separate real directories.
    for entry in ["/lib", "/lib64", "/bin", "/sbin"] {
        let path = Path::new(entry);
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = std::fs::read_link(path)
                    .map_err(|error| format!("readlink {entry}: {error}"))?;
                args.extend([
                    "--symlink".into(),
                    target.to_string_lossy().into_owned(),
                    entry.into(),
                ]);
            }
            Ok(meta) if meta.is_dir() => {
                args.extend(["--ro-bind".into(), entry.into(), entry.into()]);
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("inspect {entry}: {error}")),
        }
    }

    // /etc is needed for CA certs, resolver config, passwd/group, ld.so.cache.
    if Path::new("/etc").is_dir() {
        args.extend(["--ro-bind".into(), "/etc".into(), "/etc".into()]);
    }

    args.extend([
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        // Empty isolated /tmp; remounted read-only AFTER workspace binds under /tmp
        // so host /tmp is hidden AND writes outside the bound workspace fail with EROFS.
        "--tmpfs".into(),
        "/tmp".into(),
    ]);
    Ok(())
}

fn push_protected_overlays(
    args: &mut Vec<String>,
    writable_roots: &[VerifiedAbsPath],
    spec: &SandboxSpec,
) -> Result<(), String> {
    let empty_dir = empty_ro_placeholder_dir()?;
    let empty_dir_str = empty_dir.to_string_lossy().into_owned();

    // 1. B4 single-source top-level protected entries under every writable root.
    for root in writable_roots {
        for entry in TOP_LEVEL_PROTECTED {
            let target = root
                .join_component(entry.name)
                .map_err(|error| format!("protected entry {}: {error}", entry.name))?;
            let target_path = target.as_path();
            let target_str = target.to_string();
            let meta = match std::fs::symlink_metadata(target_path) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(format!(
                            "protected path {} is a symlink; refusing sandbox launch",
                            target_path.display()
                        ));
                    }
                    Some(meta)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(format!(
                        "inspect protected path {}: {error}",
                        target_path.display()
                    ));
                }
            };
            match entry.kind {
                ProtectedKind::ReadOnlyDir => {
                    if meta.is_some() {
                        // Existing directory (or git worktree `.git` regular file):
                        // mount read-only so normal reads/tools work while writes/renames/deletes fail.
                        args.extend(["--ro-bind".into(), target_str.clone(), target_str]);
                    } else {
                        args.extend(["--ro-bind".into(), empty_dir_str.clone(), target_str]);
                    }
                }
                ProtectedKind::DenyDir => {
                    args.extend([
                        "--perms".into(),
                        "0000".into(),
                        "--tmpfs".into(),
                        target_str.clone(),
                        "--remount-ro".into(),
                        target_str,
                    ]);
                }
                ProtectedKind::DenyFile => {
                    args.extend(["--ro-bind".into(), "/dev/null".into(), target_str]);
                }
            }
        }
    }

    // 2. Unix credential directories (single source) if nested beneath any writable root.
    if let Ok(bases) = CredentialBases::from_unix_environment() {
        for cred in bases.credential_paths().unwrap_or_default() {
            if writable_roots.iter().any(|root| cred.is_within(root)) {
                let cred_str = cred.to_string();
                match std::fs::symlink_metadata(cred.as_path()) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        return Err(format!(
                            "credential path {} is a symlink; refusing sandbox launch",
                            cred.as_path().display()
                        ));
                    }
                    Ok(meta) if meta.is_dir() => {
                        args.extend([
                            "--perms".into(),
                            "0000".into(),
                            "--tmpfs".into(),
                            cred_str.clone(),
                            "--remount-ro".into(),
                            cred_str,
                        ]);
                    }
                    Ok(_) | Err(_) => {
                        args.extend(["--ro-bind".into(), "/dev/null".into(), cred_str]);
                    }
                }
            }
        }
    }

    // 3. Caller-requested deny_write_paths (read-only if existing, /dev/null placeholder if missing).
    for raw in &spec.deny_write_paths {
        let verified = VerifiedAbsPath::from_path_native(raw)
            .map_err(|error| format!("deny_write_paths entry {}: {error}", raw.display()))?;
        if verified.is_root() {
            return Err("deny_write_paths entry cannot be filesystem root".into());
        }
        let path_str = verified.to_string();
        match std::fs::symlink_metadata(verified.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "deny_write_paths entry {} is a symlink; refusing sandbox launch",
                    verified.as_path().display()
                ));
            }
            Ok(_) => {
                args.extend(["--ro-bind".into(), path_str.clone(), path_str]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                args.extend(["--ro-bind".into(), "/dev/null".into(), path_str]);
            }
            Err(error) => {
                return Err(format!(
                    "inspect deny_write_paths entry {}: {error}",
                    verified.as_path().display()
                ));
            }
        }
    }

    // 4. Caller-requested writable_files (must not overlap any protected path).
    for raw in &spec.writable_files {
        let verified = VerifiedAbsPath::from_path_native(raw)
            .map_err(|error| format!("writable_files entry {}: {error}", raw.display()))?;
        if verified.is_root() {
            return Err("writable_files entry cannot be filesystem root".into());
        }
        for root in writable_roots {
            for entry in TOP_LEVEL_PROTECTED {
                let protected = root
                    .join_component(entry.name)
                    .map_err(|error| format!("protected entry {}: {error}", entry.name))?;
                if verified.is_within(&protected) {
                    return Err(format!(
                        "writable_files entry {} overlaps protected path {}",
                        verified.as_path().display(),
                        protected.as_path().display()
                    ));
                }
            }
        }
        match std::fs::symlink_metadata(verified.as_path()) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "writable_files entry {} is a symlink; refusing sandbox launch",
                    verified.as_path().display()
                ));
            }
            Ok(meta) if meta.is_file() => {
                let path_str = verified.to_string();
                args.extend(["--bind".into(), path_str.clone(), path_str]);
            }
            Ok(_) => {
                return Err(format!(
                    "writable_files entry {} is not a regular file",
                    verified.as_path().display()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "inspect writable_files entry {}: {error}",
                    verified.as_path().display()
                ));
            }
        }
    }

    Ok(())
}

/// Build the full `bwrap` argv array invoking `helper_exe` as the inner init.
///
/// The resulting argv NEVER contains caller env values; caller env travels
/// inside the `SandboxRequest` (stdin for direct exec, `0o600` random payload
/// file for PTY exec).
pub(crate) fn build_bwrap_argv(
    spec: &SandboxSpec,
    helper_exe: &Path,
    cwd: Option<&str>,
    pty_payload_path: Option<&Path>,
) -> Result<(PathBuf, Vec<String>), String> {
    let bwrap_exe = trusted_bwrap_path()
        .ok_or_else(|| "trusted bwrap binary (/usr/bin/bwrap or /bin/bwrap) not found".to_owned())?
        .to_path_buf();

    let mut writable_roots: Vec<VerifiedAbsPath> = Vec::with_capacity(spec.writable_roots.len());
    for root in &spec.writable_roots {
        let verified = VerifiedAbsPath::from_path_native(root)
            .map_err(|error| format!("writable root {}: {error}", root.display()))?;
        if verified.is_root() {
            return Err("filesystem root cannot be a sandbox writable root".into());
        }
        let meta = std::fs::symlink_metadata(verified.as_path()).map_err(|error| {
            format!("inspect writable root {}: {error}", verified.as_path().display())
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "writable root {} must be a real directory (not a symlink)",
                verified.as_path().display()
            ));
        }
        if !writable_roots.contains(&verified) {
            writable_roots.push(verified);
        }
    }

    let helper_str = helper_exe
        .to_str()
        .ok_or_else(|| "sandbox helper path is not valid UTF-8".to_owned())?;

    let mut args: Vec<String> = vec![
        "--die-with-parent".into(),
        "--unshare-all".into(),
        "--new-session".into(),
        "--clearenv".into(),
        "--setenv".into(),
        "PATH".into(),
        "/usr/bin:/bin".into(),
    ];
    if spec.network == NetworkPolicy::Allow {
        args.push("--share-net".into());
    }

    push_minimal_system_root(&mut args)?;

    // Bind shallower writable roots first so a parent mount never shadows a
    // deeper root or its TOP_LEVEL_PROTECTED overlays.
    writable_roots.sort_by_key(|root| (root.as_path().components().count(), root.to_string()));

    // Mount writable roots first, then overlay read-only/denied protected paths.
    for root in &writable_roots {
        let root_str = root.to_string();
        args.extend(["--bind".into(), root_str.clone(), root_str]);
    }
    push_protected_overlays(&mut args, &writable_roots, spec)?;

    // Bind PTY payload BEFORE remounting /tmp read-only so bwrap can create
    // the mountpoint inside the isolated tmpfs while keeping the file itself RO.
    if let Some(payload) = pty_payload_path {
        let payload_str = payload
            .to_str()
            .ok_or_else(|| "PTY payload path is not valid UTF-8".to_owned())?;
        args.extend(["--ro-bind".into(), payload_str.into(), payload_str.into()]);
    }

    // Remount isolated /tmp read-only AFTER any workspace/overlay/payload binds
    // under /tmp so host /tmp stays hidden and writes outside writable_roots
    // fail with EROFS.
    args.extend(["--remount-ro".into(), "/tmp".into()]);

    // Expose helper executable read-only inside the minimal root.
    args.extend(["--ro-bind".into(), helper_str.into(), helper_str.into()]);

    if let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) {
        args.extend(["--chdir".into(), cwd.to_owned()]);
    }

    args.push("--".into());
    args.push(helper_str.to_owned());
    if let Some(payload) = pty_payload_path {
        args.push(HELPER_PTY_SUBCOMMAND.into());
        args.push(payload.to_string_lossy().into_owned());
    } else {
        args.push(HELPER_SUBCOMMAND.into());
    }

    Ok((bwrap_exe, args))
}
