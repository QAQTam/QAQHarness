//! P1-7 secure temporary payload handoff for PTY sandbox launches.
//!
//! Creates a random, owner-only (`0o600`), exclusively created (`O_CREAT|O_EXCL`)
//! file under the host temp dir with `O_NOFOLLOW`. The helper validates prefix,
//! ownership, regular-file type, single hard-link count, and size cap before
//! reading and unlinking.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::protocol::SandboxRequest;

const PAYLOAD_PREFIX: &str = "qaqh-sbx-pty-";
const PAYLOAD_SUFFIX: &str = ".json";
const MAX_PAYLOAD_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CREATE_ATTEMPTS: usize = 16;

fn random_hex_nonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    let mut dev = File::open("/dev/urandom")
        .map_err(|error| format!("open /dev/urandom for sandbox payload nonce: {error}"))?;
    dev.read_exact(&mut bytes)
        .map_err(|error| format!("read /dev/urandom for sandbox payload nonce: {error}"))?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

fn validate_payload_path(path: &Path) -> Result<(), String> {
    let temp_dir = std::env::temp_dir();
    if path.parent() != Some(temp_dir.as_path()) {
        return Err("sandbox payload path is outside the expected temp directory".into());
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err("sandbox payload path has invalid filename".into());
    };
    if !name.starts_with(PAYLOAD_PREFIX) || !name.ends_with(PAYLOAD_SUFFIX) {
        return Err("sandbox payload path does not match expected prefix/suffix".into());
    }
    Ok(())
}

/// Atomically create a random `0o600` payload file with `O_CREAT|O_EXCL|O_NOFOLLOW`.
pub(crate) fn write_pty_payload(request: &SandboxRequest) -> Result<PathBuf, String> {
    let payload = serde_json::to_vec(request)
        .map_err(|error| format!("serialize sandbox request: {error}"))?;
    if payload.len() as u64 > MAX_PAYLOAD_BYTES {
        return Err("serialized sandbox payload exceeds maximum size".into());
    }
    let temp_dir = std::env::temp_dir();
    for _ in 0..MAX_CREATE_ATTEMPTS {
        let nonce = random_hex_nonce()?;
        let path = temp_dir.join(format!("{PAYLOAD_PREFIX}{nonce}{PAYLOAD_SUFFIX}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(&payload) {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!("write sandbox payload: {error}"));
                }
                if let Err(error) = file.sync_all() {
                    let _ = std::fs::remove_file(&path);
                    return Err(format!("sync sandbox payload: {error}"));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create sandbox payload: {error}")),
        }
    }
    Err("failed to allocate unique sandbox payload file".into())
}

/// Validate, open with `O_NOFOLLOW`, read, and unlink a PTY payload file.
pub(super) fn read_and_unlink_pty_payload(raw_path: &str) -> Result<Vec<u8>, super::SandboxError> {
    let path = Path::new(raw_path);
    validate_payload_path(path).map_err(super::SandboxError::Unsupported)?;

    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(super::SandboxError::Io)?;
    let meta = file.metadata().map_err(super::SandboxError::Io)?;
    let euid = unsafe { libc::geteuid() };
    if !meta.file_type().is_file() {
        return Err(super::SandboxError::Unsupported(
            "sandbox payload is not a regular file".into(),
        ));
    }
    if meta.uid() != euid {
        return Err(super::SandboxError::Unsupported(
            "sandbox payload is not owned by the current user".into(),
        ));
    }
    if meta.nlink() != 1 {
        return Err(super::SandboxError::Unsupported(
            "sandbox payload has unexpected hard link count".into(),
        ));
    }
    if meta.len() > MAX_PAYLOAD_BYTES {
        let _ = std::fs::remove_file(path);
        return Err(super::SandboxError::Unsupported(
            "sandbox payload exceeds maximum size".into(),
        ));
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut buf).map_err(super::SandboxError::Io)?;
    drop(file);
    let _ = std::fs::remove_file(path);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NetworkPolicy, SandboxBackend, SandboxSpec};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn payload_is_random_0600_and_rejects_foreign_paths() {
        let req = SandboxRequest {
            spec: SandboxSpec {
                enabled: true,
                backend: SandboxBackend::LinuxLandlockSeccomp,
                writable_roots: vec![std::env::temp_dir()],
                writable_files: Vec::new(),
                deny_write_paths: Vec::new(),
                network: NetworkPolicy::Deny,
                max_open_files: Some(1024),
                redirect: false,
                workspace_root: None,
            },
            argv: vec!["true".into()],
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        };
        let p1 = write_pty_payload(&req).expect("write p1");
        let p2 = write_pty_payload(&req).expect("write p2");
        assert_ne!(p1, p2, "payload paths must be randomized");
        let mode = std::fs::symlink_metadata(&p1)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "payload must be created with 0o600");

        let bytes = read_and_unlink_pty_payload(p1.to_str().unwrap()).expect("read p1");
        assert!(!bytes.is_empty());
        assert!(!p1.exists(), "payload must be unlinked after read");

        let _ = std::fs::remove_file(&p2);
        assert!(read_and_unlink_pty_payload("/etc/passwd").is_err());
        assert!(read_and_unlink_pty_payload("/tmp/not-a-qaqh-payload.json").is_err());
    }
}
