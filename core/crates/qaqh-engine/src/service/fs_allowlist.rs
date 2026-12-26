
use std::io::Read;
use std::path::{Path, PathBuf};

use qaqh_tools::workspace::permission::{
    is_self_administration_path, normalize_lexically, path_within_dir, resolve_target_path,
};
use serde::{Deserialize, Serialize};

use crate::error::{QaqhError, QaqhResult};
use crate::service::QaqhService;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub size: u64,
    pub modified_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsReadResult {
    pub path: String,
    pub size: u64,
    pub truncated: bool,
    pub content: String,
}

fn is_absolute_like(path: &str) -> bool {
    path.starts_with('/') || Path::new(path).is_absolute()
}

pub(crate) fn allowed_roots(
    owners: &qaqh_session::owner::OwnerDirectory,
) -> QaqhResult<Vec<PathBuf>> {
    let (workspaces, sessions) = owners
        .db()
        .read_blocking(|conn| -> Result<_, qaqh_session::db::DbError> {
            Ok((
                qaqh_session::db::workspace::list(conn)?,
                qaqh_session::db::sessions::list_sessions(conn, false, 256)?,
            ))
        })
        .map_err(QaqhError::message)?;
    let mut roots: Vec<PathBuf> = Vec::new();

    roots.push(qaqh_config_schema::platform::data_dir());
    for workspace in workspaces {
        if !workspace.path.is_empty() {
            roots.push(PathBuf::from(workspace.path));
        }
    }

    for row in sessions {
        if let Some(cwd) = row.cwd.as_deref().filter(|c| !c.is_empty() && *c != ".") {
            roots.push(PathBuf::from(
                qaqh_session::grouping::repair_legacy_backslash_cwd(cwd),
            ));
        }
    }
    Ok(roots)
}

fn path_allowed(
    owners: &qaqh_session::owner::OwnerDirectory,
    path: &Path,
    scope_session: Option<&str>,
) -> QaqhResult<bool> {
    if is_self_administration_path(path) {
        return Ok(false);
    }
    let normalized = normalize_lexically(&resolve_target_path(path.to_path_buf()));
    if let Some(session_id) = scope_session {
        let Some(cwd) = crate::registry::spawn::session_cwd(owners, session_id) else {
            return Ok(false);
        };
        let scoped_root = normalize_lexically(&resolve_target_path(PathBuf::from(
            qaqh_session::grouping::repair_legacy_backslash_cwd(&cwd),
        )));
        if !path_within_dir(&normalized, &scoped_root) {
            return Ok(false);
        }
    }
    Ok(allowed_roots(owners)?.iter().any(|root| {
        let root = normalize_lexically(&resolve_target_path(root.clone()));
        path_within_dir(&normalized, &root)
    }))
}

fn forbidden(kind: &str, path: &str) -> QaqhError {
    QaqhError::Forbidden {
        message: format!("{kind} {path}: path is outside the allowed roots"),
    }
}

fn relative_components_within_root(root: &Path, target: &Path) -> Option<Vec<std::ffi::OsString>> {
    use std::path::Component;
    let root_norm = qaqh_config_schema::platform::strip_verbatim(&normalize_lexically(root));
    let target_norm = qaqh_config_schema::platform::strip_verbatim(&normalize_lexically(target));
    let root_parts: Vec<Component<'_>> = root_norm.components().collect();
    let target_parts: Vec<Component<'_>> = target_norm.components().collect();
    if root_parts.is_empty() || target_parts.len() < root_parts.len() {
        return None;
    }
    for (r, t) in root_parts.iter().zip(target_parts.iter()) {
        let eq = if cfg!(windows) {
            r.as_os_str().to_string_lossy().eq_ignore_ascii_case(&t.as_os_str().to_string_lossy())
        } else {
            r.as_os_str() == t.as_os_str()
        };
        if !eq {
            return None;
        }
    }
    let mut rel = Vec::with_capacity(target_parts.len() - root_parts.len());
    for part in &target_parts[root_parts.len()..] {
        match part {
            Component::Normal(name) => rel.push(name.to_os_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(rel)
}

fn open_dir_within_root(
    root: &Path,
    target: &Path,
    op: &'static str,
    display_path: &str,
) -> QaqhResult<cap_std::fs::Dir> {
    let rel = relative_components_within_root(root, target)
        .ok_or_else(|| forbidden(op, display_path))?;
    let root = qaqh_config_schema::platform::strip_trailing_separators(root);
    qaqh_config_schema::platform::reject_link_or_reparse(&root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            QaqhError::Io {
                op,
                path: display_path.to_string(),
                source: error,
            }
        } else {
            forbidden(op, display_path)
        }
    })?;
    let root_meta = std::fs::symlink_metadata(&root).map_err(|source| QaqhError::Io {
        op,
        path: display_path.to_string(),
        source,
    })?;
    if !root_meta.is_dir() {
        return Err(forbidden(op, display_path));
    }
    let mut dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())
        .map_err(|source| QaqhError::Io {
            op,
            path: display_path.to_string(),
            source,
        })?;
    for part in rel {
        let meta = dir.symlink_metadata(&part).map_err(|source| QaqhError::Io {
            op,
            path: display_path.to_string(),
            source,
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(forbidden(op, display_path));
        }
        dir = dir.open_dir(&part).map_err(|source| QaqhError::Io {
            op,
            path: display_path.to_string(),
            source,
        })?;
    }
    Ok(dir)
}

fn read_file_within_root(
    root: &Path,
    file_path: &Path,
    path: &str,
    max_bytes: u64,
) -> QaqhResult<FsReadResult> {
    let rel = relative_components_within_root(root, file_path)
        .ok_or_else(|| forbidden("fs.read", path))?;
    let Some((leaf, parents)) = rel.split_last() else {
        return Err(QaqhError::invalid(format!("fs.read {path}: not a file")));
    };
    let root = qaqh_config_schema::platform::strip_trailing_separators(root);
    qaqh_config_schema::platform::reject_link_or_reparse(&root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            QaqhError::Io {
                op: "fs.read",
                path: path.to_string(),
                source: error,
            }
        } else {
            forbidden("fs.read", path)
        }
    })?;
    let root_meta = std::fs::symlink_metadata(&root).map_err(|source| QaqhError::Io {
        op: "fs.read",
        path: path.to_string(),
        source,
    })?;
    if !root_meta.is_dir() {
        return Err(forbidden("fs.read", path));
    }
    let mut dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())
        .map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
    for part in parents {
        let meta = dir.symlink_metadata(part).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(forbidden("fs.read", path));
        }
        dir = dir.open_dir(part).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
    }
    let link_meta = dir.symlink_metadata(leaf).map_err(|source| QaqhError::Io {
        op: "fs.read",
        path: path.to_string(),
        source,
    })?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return Err(forbidden("fs.read", path));
    }
    let file = dir.open(leaf).map_err(|source| QaqhError::Io {
        op: "fs.read",
        path: path.to_string(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| QaqhError::Io {
        op: "fs.read",
        path: path.to_string(),
        source,
    })?;
    if !meta.is_file() {
        return Err(QaqhError::invalid(format!("fs.read {path}: not a file")));
    }
    let cap = max_bytes.clamp(1, 8 * 1024 * 1024) as usize;
    let mut data = Vec::new();
    std::io::Read::take(file, (cap + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
    let truncated = data.len() > cap;
    data.truncate(cap);
    Ok(FsReadResult {
        path: path.to_string(),
        size: meta.len(),
        truncated,
        content: String::from_utf8_lossy(&data).into_owned(),
    })
}

fn list_directory_within_root(
    root: &Path,
    dir: &Path,
    path: &str,
) -> QaqhResult<Vec<FsEntry>> {
    let dir_handle = open_dir_within_root(root, dir, "fs.list", path)?;
    let mut entries: Vec<FsEntry> = Vec::new();
    for entry in dir_handle.entries().map_err(|source| QaqhError::Io {
        op: "fs.list",
        path: path.to_string(),
        source,
    })? {
        let entry = entry.map_err(|source| QaqhError::Io {
            op: "fs.list",
            path: path.to_string(),
            source,
        })?;
        let os_name = entry.file_name();
        let name = os_name.to_string_lossy().into_owned();
        let entry_path = dir.join(&os_name);

        let Ok(meta) = dir_handle.symlink_metadata(&os_name) else {
            entries.push(FsEntry {
                name,
                path: entry_path.to_string_lossy().into_owned(),
                is_dir: false,
                is_file: false,
                size: 0,
                modified_ms: None,
            });
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.into_std().duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64);
        entries.push(FsEntry {
            name,
            path: entry_path.to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            is_file: meta.is_file(),
            size: meta.len(),
            modified_ms,
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(entries)
}

impl QaqhService {

    pub fn list_remote_directory(
        &self,
        path: &str,
        scope_session: Option<&str>,
    ) -> QaqhResult<Vec<FsEntry>> {
        let dir = Path::new(path);
        if !is_absolute_like(path) {
            return Err(QaqhError::invalid(
                "list_remote_directory requires an absolute path",
            ));
        }
        if !path_allowed(&self.owners, dir, scope_session)? {
            return Err(forbidden("list_remote_directory", path));
        }
        let root = matched_allowed_root(&self.owners, dir, scope_session)?
            .ok_or_else(|| forbidden("list_remote_directory", path))?;
        list_directory_within_root(&root, dir, path)
    }

    pub fn read_remote_file(
        &self,
        path: &str,
        max_bytes: u64,
        scope_session: Option<&str>,
    ) -> QaqhResult<FsReadResult> {
        let file_path = Path::new(path);
        if !is_absolute_like(path) {
            return Err(QaqhError::invalid(
                "read_remote_file requires an absolute path",
            ));
        }
        if !path_allowed(&self.owners, file_path, scope_session)? {
            return Err(forbidden("read_remote_file", path));
        }
        let root = matched_allowed_root(&self.owners, file_path, scope_session)?
            .ok_or_else(|| forbidden("read_remote_file", path))?;
        read_file_within_root(&root, file_path, path, max_bytes)
    }
}

fn matched_allowed_root(
    owners: &qaqh_session::owner::OwnerDirectory,
    path: &Path,
    scope_session: Option<&str>,
) -> QaqhResult<Option<PathBuf>> {
    let normalized = normalize_lexically(&resolve_target_path(path.to_path_buf()));
    if let Some(session_id) = scope_session {
        let Some(cwd) = crate::registry::spawn::session_cwd(owners, session_id) else {
            return Ok(None);
        };
        let scoped_root = normalize_lexically(&resolve_target_path(PathBuf::from(
            qaqh_session::grouping::repair_legacy_backslash_cwd(&cwd),
        )));
        if !path_within_dir(&normalized, &scoped_root) {
            return Ok(None);
        }
        return Ok(Some(scoped_root));
    }
    Ok(allowed_roots(owners)?
        .into_iter()
        .map(|root| normalize_lexically(&resolve_target_path(root)))
        .find(|root| path_within_dir(&normalized, root)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_list_within_root_work_for_regular_files() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("hello.txt");
        std::fs::write(&file, "hello world").unwrap();

        let entries =
            list_directory_within_root(root.path(), root.path(), &root.path().to_string_lossy())
                .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "sub");
        assert!(entries[0].is_dir);

        let read =
            read_file_within_root(root.path(), &file, &file.to_string_lossy(), 64).unwrap();
        assert_eq!(read.content, "hello world");
        assert!(!read.truncated);
    }

    #[cfg(windows)]
    #[test]
    fn read_and_list_reject_junction_escape_windows() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "TOP SECRET").unwrap();

        let link = root.path().join("escape");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(outside.path())
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");

        let target_file = link.join("secret.txt");
        assert!(
            read_file_within_root(
                root.path(),
                &target_file,
                &target_file.to_string_lossy(),
                1024
            )
            .is_err(),
            "reading through escaping junction must be rejected"
        );
        assert!(
            list_directory_within_root(root.path(), &link, &link.to_string_lossy()).is_err(),
            "listing escaping junction must be rejected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_and_list_reject_symlink_escape_unix() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "TOP SECRET").unwrap();

        let link = root.path().join("escape");
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();

        let target_file = link.join("secret.txt");
        assert!(
            read_file_within_root(
                root.path(),
                &target_file,
                &target_file.to_string_lossy(),
                1024
            )
            .is_err(),
            "reading through escaping symlink must be rejected"
        );
        assert!(
            list_directory_within_root(root.path(), &link, &link.to_string_lossy()).is_err(),
            "listing escaping symlink must be rejected"
        );
    }
}
