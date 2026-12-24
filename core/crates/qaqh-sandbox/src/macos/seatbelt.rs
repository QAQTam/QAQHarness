//! SBPL policy generator and trusted `/usr/bin/sandbox-exec` launcher.
//!
//! In Apple Seatbelt SBPL the **last matching rule wins**, so rule order is:
//! 1. `(version 1)` + `(allow default)`
//! 2. `(deny file-write*)` (default-deny all filesystem writes)
//! 3. Allow writes strictly to `writable_roots`, `writable_files`, and minimal
//!    character devices (`/dev/null`, `/dev/zero`, `/dev/tty`, `/dev/ttys*`).
//! 4. Deny rules overlaid LAST so protected paths cannot be bypassed:
//!    - `TOP_LEVEL_PROTECTED` directly below every writable root (B4 single source)
//!    - `spec.deny_write_paths`
//!    - `CREDENTIAL_PROTECTED` (plus macOS `~/Library/Keychains`)
//!    - `(deny network*)` when `NetworkPolicy::Deny` (blocks IPv4/IPv6/UNIX sockets).

use std::path::{Path, PathBuf};

use crate::protected_paths::{CredentialBases, ProtectedKind, TOP_LEVEL_PROTECTED};
use crate::{NetworkPolicy, SandboxSpec};

pub(crate) const SANDBOX_EXEC_PATH: &str = "/usr/bin/sandbox-exec";

/// Return the trusted absolute `/usr/bin/sandbox-exec` path if present.
pub(crate) fn trusted_sandbox_exec_path() -> Option<&'static Path> {
    let path = Path::new(SANDBOX_EXEC_PATH);
    path.is_file().then_some(path)
}

fn escape_sbpl_string(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("SBPL path must not be empty".to_owned());
    }
    if raw.contains('\0') || raw.contains('\n') || raw.contains('\r') {
        return Err(format!("SBPL path contains forbidden control character: {raw:?}"));
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    Ok(out)
}

fn push_deny_path(lines: &mut Vec<String>, ops: &str, path: &Path, is_file_only: bool) -> Result<(), String> {
    let raw = path.to_string_lossy();
    let escaped = escape_sbpl_string(&raw)?;
    if is_file_only {
        lines.push(format!("(deny {ops} (literal \"{escaped}\"))"));
    } else {
        lines.push(format!("(deny {ops} (subpath \"{escaped}\"))"));
    }
    // Also deny the canonicalized target when the path traverses a symlink
    // (e.g. `/var` -> `/private/var` or `/tmp` -> `/private/tmp`).
    if let Ok(canon) = std::fs::canonicalize(path)
        && canon != path
    {
        let canon_escaped = escape_sbpl_string(&canon.to_string_lossy())?;
        if is_file_only {
            lines.push(format!("(deny {ops} (literal \"{canon_escaped}\"))"));
        } else {
            lines.push(format!("(deny {ops} (subpath \"{canon_escaped}\"))"));
        }
    }
    Ok(())
}

/// Build the Seatbelt SBPL profile string for `spec`.
///
/// `extra_deny_read` is used by the in-process behavioral preflight probe to
/// verify read blocking against a disposable canary without touching real user
/// credentials.
pub(crate) fn build_profile(
    spec: &SandboxSpec,
    extra_deny_read: &[PathBuf],
) -> Result<String, String> {
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        "(deny file-write*)".to_owned(),
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/dtracehelper\") (literal \"/dev/tty\"))".to_owned(),
        "(allow file-write* (regex #\"^/dev/ttys[0-9]+$\"))".to_owned(),
    ];

    for root in &spec.writable_roots {
        let escaped = escape_sbpl_string(&root.to_string_lossy())?;
        lines.push(format!("(allow file-write* (subpath \"{escaped}\"))"));
    }

    for file in &spec.writable_files {
        let target = std::fs::canonicalize(file).unwrap_or_else(|_| file.clone());
        let escaped = escape_sbpl_string(&target.to_string_lossy())?;
        lines.push(format!("(allow file-write* (literal \"{escaped}\"))"));
    }

    // B4 single source: top-level protected entries directly below every writable root.
    for root in &spec.writable_roots {
        for entry in TOP_LEVEL_PROTECTED {
            let target = root.join(entry.name);
            match entry.kind {
                ProtectedKind::ReadOnlyDir => {
                    push_deny_path(&mut lines, "file-write*", &target, false)?;
                }
                ProtectedKind::DenyDir => {
                    push_deny_path(&mut lines, "file-read* file-write*", &target, false)?;
                }
                ProtectedKind::DenyFile => {
                    push_deny_path(&mut lines, "file-read* file-write*", &target, true)?;
                }
            }
        }
    }

    // Explicit per-spec deny_write_paths.
    for deny in &spec.deny_write_paths {
        push_deny_path(&mut lines, "file-write*", deny, false)?;
    }

    // B4 single source: Unix credential directories (fail-closed if HOME missing).
    let bases = CredentialBases::from_unix_environment()
        .map_err(|error| format!("resolve macOS credential bases: {error}"))?;
    for cred in bases
        .credential_paths()
        .map_err(|error| format!("expand macOS credential protected paths: {error}"))?
    {
        push_deny_path(&mut lines, "file-read* file-write*", cred.as_path(), false)?;
    }
    if let Some(home) = bases.home.as_ref() {
        let keychains = home.as_path().join("Library").join("Keychains");
        push_deny_path(&mut lines, "file-read* file-write*", &keychains, false)?;
    }

    for canary in extra_deny_read {
        push_deny_path(&mut lines, "file-read* file-write*", canary, true)?;
    }

    if spec.network == NetworkPolicy::Deny {
        lines.push("(deny network*)".to_owned());
    }

    Ok(lines.join("\n"))
}

/// Build `(executable, args)` for invoking `/usr/bin/sandbox-exec`.
pub(crate) fn build_sandbox_exec_argv(
    spec: &SandboxSpec,
    target_argv: &[String],
    extra_deny_read: &[PathBuf],
) -> Result<(PathBuf, Vec<String>), String> {
    if target_argv.is_empty() {
        return Err("sandbox target argv is empty".to_owned());
    }
    let exe = trusted_sandbox_exec_path()
        .ok_or_else(|| format!("{SANDBOX_EXEC_PATH} not found on macOS (fail-closed)"))?;
    let profile = build_profile(spec, extra_deny_read)?;
    let mut args = Vec::with_capacity(target_argv.len() + 3);
    args.push("-p".to_owned());
    args.push(profile);
    args.push("--".to_owned());
    args.extend(target_argv.iter().cloned());
    Ok((exe.to_path_buf(), args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbpl_escape_rejects_control_chars_and_escapes_quotes() {
        assert!(escape_sbpl_string("").is_err());
        assert!(escape_sbpl_string("/tmp/a\nb").is_err());
        assert!(escape_sbpl_string("/tmp/a\0b").is_err());
        assert_eq!(
            escape_sbpl_string(r#"/tmp/a"b\c"#).expect("escape"),
            r#"/tmp/a\"b\\c"#
        );
    }

    #[test]
    fn profile_overlays_denies_after_allows_and_blocks_network() {
        let mut spec = SandboxSpec::workspace_write(PathBuf::from("/private/tmp/ws"));
        spec.backend = crate::SandboxBackend::MacosSeatbelt;
        spec.deny_write_paths.push(PathBuf::from("/private/tmp/ws/readonly"));
        spec.network = NetworkPolicy::Deny;
        let profile = build_profile(&spec, &[]).expect("profile");
        let allow_pos = profile
            .find("(allow file-write* (subpath \"/private/tmp/ws\"))")
            .expect("allow writable root");
        let git_pos = profile
            .find("(deny file-write* (subpath \"/private/tmp/ws/.git\"))")
            .expect("deny .git write");
        let db_pos = profile
            .find("(deny file-read* file-write* (literal \"/private/tmp/ws/qaqh.db\"))")
            .expect("deny qaqh.db");
        let ro_pos = profile
            .find("(deny file-write* (subpath \"/private/tmp/ws/readonly\"))")
            .expect("deny_write_paths");
        let net_pos = profile.find("(deny network*)").expect("deny network");
        assert!(allow_pos < git_pos);
        assert!(allow_pos < db_pos);
        assert!(allow_pos < ro_pos);
        assert!(allow_pos < net_pos);
        assert!(profile.contains("Library/Keychains"));
    }
}
