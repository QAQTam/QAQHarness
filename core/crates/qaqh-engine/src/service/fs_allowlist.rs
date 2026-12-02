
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

    roots.push(qaqh_config::platform::data_dir());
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
        let mut entries: Vec<FsEntry> = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|source| QaqhError::Io {
            op: "fs.list",
            path: path.to_string(),
            source,
        })? {
            let entry = entry.map_err(|source| QaqhError::Io {
                op: "fs.list",
                path: path.to_string(),
                source,
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let entry_path = entry.path();

            let Ok(meta) = entry.metadata() else {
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
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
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
        let meta = std::fs::metadata(file_path).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
        if !meta.is_file() {
            return Err(QaqhError::invalid(format!("fs.read {path}: not a file")));
        }
        let cap = max_bytes.clamp(1, 8 * 1024 * 1024) as usize;
        let file = std::fs::File::open(file_path).map_err(|source| QaqhError::Io {
            op: "fs.read",
            path: path.to_string(),
            source,
        })?;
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
}
