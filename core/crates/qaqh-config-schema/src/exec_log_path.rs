//! Single path rule for a session's authoritative exec log.
//!
//! Owner pump writes, spill notices, and read admission all use this module.
//! The directory stays under `data_dir/sessions/<session_id>/exec` so session
//! deletion removes it with the rest of the session tree.

use std::io;
use std::path::{Component, Path, PathBuf};

pub fn session_id_is_one_component(session_id: &str) -> bool {
    let id = session_id.trim();
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

pub fn exec_output_log_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("sessions").join(session_id).join("exec")
}

pub fn exec_output_log_path(data_dir: &Path, session_id: &str, exec_session_id: &str) -> PathBuf {
    exec_output_log_dir(data_dir, session_id).join(format!("{exec_session_id}.log"))
}

fn component_eq(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

fn plain_components(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                out.push(prefix.as_os_str().to_string_lossy().into_owned());
            }
            Component::RootDir => out.push(String::new()),
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Normal(name) => out.push(name.to_string_lossy().into_owned()),
        }
    }
    Some(out)
}

fn same_path(left: &Path, right: &Path) -> bool {
    let Some(left) = plain_components(left) else {
        return false;
    };
    let Some(right) = plain_components(right) else {
        return false;
    };
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| component_eq(a, &b))
}

pub fn is_log_file_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".log") else {
        return false;
    };
    !stem.is_empty()
        && stem != "."
        && stem != ".."
        && !stem.contains('/')
        && !stem.contains('\\')
        && !stem.contains('\0')
}

/// `candidate` is the exec directory itself, or one direct `*.log` child.
///
/// Both paths must already be lexically normalized. `..` is rejected.
pub fn is_direct_exec_log_target(exec_dir: &Path, candidate: &Path) -> bool {
    if same_path(candidate, exec_dir) {
        return true;
    }
    let Some(parent) = candidate.parent() else {
        return false;
    };
    if !same_path(parent, exec_dir) {
        return false;
    }
    candidate
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_log_file_name)
}

fn metadata_is_real_dir(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(false),
        Ok(meta) => Ok(meta.is_dir()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Create the session exec-log directory when missing.
///
/// A symlink (the directory itself or its session parent) is refused. Missing
/// read-only sandbox grants cannot be trusted, so callers mount only the `Ok`
/// path this returns.
pub fn prepare_exec_log_dir(data_dir: &Path, session_id: &str) -> io::Result<PathBuf> {
    if !session_id_is_one_component(session_id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "exec log session id must be one path component",
        ));
    }
    let dir = exec_output_log_dir(data_dir, session_id);
    if metadata_is_real_dir(&dir)? {
        return Ok(dir);
    }
    if std::fs::symlink_metadata(&dir).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "exec log directory is not a real directory",
        ));
    }
    if let Some(parent) = dir.parent()
        && std::fs::symlink_metadata(parent).is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "exec log session directory is a symlink",
        ));
    }
    std::fs::create_dir_all(&dir)?;
    if !metadata_is_real_dir(&dir)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "exec log directory is not a real directory",
        ));
    }
    Ok(dir)
}

/// Existing real exec-log directory, if the session id is safe and the
/// directory is already a non-symlink directory.
pub fn existing_exec_log_dir(data_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if !session_id_is_one_component(session_id) {
        return None;
    }
    let dir = exec_output_log_dir(data_dir, session_id);
    metadata_is_real_dir(&dir)
        .ok()
        .filter(|real| *real)
        .map(|_| dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_log_target_rejects_siblings_and_nested_names() {
        let dir = Path::new("/data/sessions/ses_A/exec");
        assert!(is_direct_exec_log_target(dir, dir));
        assert!(is_direct_exec_log_target(dir, &dir.join("execs_01.log")));
        assert!(!is_direct_exec_log_target(
            dir,
            &dir.join("nested").join("execs_01.log")
        ));
        assert!(!is_direct_exec_log_target(
            dir,
            Path::new("/data/sessions/ses_A/handoff/handoff-1.md")
        ));
        assert!(!is_direct_exec_log_target(dir, &dir.join("notes.txt")));
        assert!(!is_direct_exec_log_target(
            dir,
            Path::new("/data/sessions/ses_A/exec/../handoff")
        ));
        assert!(!session_id_is_one_component("ses/evil"));
        assert!(!session_id_is_one_component(".."));
    }

    #[test]
    fn prepare_creates_a_real_directory_and_refuses_a_second_kind() {
        let root = std::env::temp_dir().join(format!("qaqh-exec-log-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let created = prepare_exec_log_dir(&root, "ses_A").unwrap();
        assert_eq!(created, root.join("sessions").join("ses_A").join("exec"));
        assert!(created.is_dir());
        assert!(prepare_exec_log_dir(&root, "ses/evil").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
