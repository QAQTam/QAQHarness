//! Direct `std::fs` executor for the sandboxed `fs-worker` process.
//!
//! Security boundary note (ADR-0088): this code is designed to run *inside* the
//! OS sandbox (`bwrap` / `MXC` / `Seatbelt`). It intentionally does not reimplement
//! allow/deny policy rules in user space — kernel `EPERM` errors are returned as
//! [`FsErrorKind::PermissionDenied`] so the host can surface structured approvals.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use super::protocol::{
    FsDirEntry, FsError, FsErrorKind, FsGrepMatch, FsMetadata, FsRequest, FsResponse, FsWalkEntry,
};
use super::{
    FS_WORKER_PROTOCOL_VERSION, MAX_GREP_FILE_BYTES, MAX_GREP_MATCHES, MAX_READ_BYTES,
    MAX_WALK_ENTRIES, read_frame, write_frame,
};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn serve_stream<R: Read, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    while let Some(request) = read_frame::<_, FsRequest>(reader)? {
        let response = handle_request(&request);
        write_frame(writer, &response)?;
    }
    Ok(())
}

pub fn handle_request(request: &FsRequest) -> FsResponse {
    match dispatch(request) {
        Ok(resp) => resp,
        Err(err) => FsResponse::Error(err),
    }
}

fn dispatch(request: &FsRequest) -> Result<FsResponse, FsError> {
    match request {
        FsRequest::Ping => Ok(FsResponse::Pong {
            protocol_version: FS_WORKER_PROTOCOL_VERSION,
        }),
        FsRequest::Stat {
            path,
            follow_symlinks,
        } => stat_path(path, *follow_symlinks).map(FsResponse::Metadata),
        FsRequest::Read { path, max_bytes } => read_file(path, *max_bytes),
        FsRequest::ListDir { path } => list_dir(path).map(FsResponse::DirEntries),
        FsRequest::WriteAtomic {
            path,
            bytes,
            create_parents,
        } => {
            write_atomic(path, bytes, *create_parents)?;
            Ok(FsResponse::Unit)
        }
        FsRequest::CreateDirAll { path } => {
            ensure_non_empty(path)?;
            fs::create_dir_all(path).map_err(|err| FsError::from_io(&err))?;
            Ok(FsResponse::Unit)
        }
        FsRequest::RemoveFile { path } => {
            ensure_non_empty(path)?;
            fs::remove_file(path).map_err(|err| FsError::from_io(&err))?;
            Ok(FsResponse::Unit)
        }
        FsRequest::RemoveDirAll { path } => {
            ensure_non_empty(path)?;
            fs::remove_dir_all(path).map_err(|err| FsError::from_io(&err))?;
            Ok(FsResponse::Unit)
        }
        FsRequest::Rename { from, to } => {
            ensure_non_empty(from)?;
            ensure_non_empty(to)?;
            fs::rename(from, to).map_err(|err| FsError::from_io(&err))?;
            Ok(FsResponse::Unit)
        }
        FsRequest::Walk {
            root,
            max_depth,
            max_entries,
        } => walk(root, *max_depth, *max_entries),
        FsRequest::Grep {
            root,
            needle,
            case_sensitive,
            max_matches,
        } => grep(root, needle, *case_sensitive, *max_matches),
    }
}

fn ensure_non_empty(path: &Path) -> Result<(), FsError> {
    if path.as_os_str().is_empty() {
        return Err(FsError::new(
            FsErrorKind::InvalidInput,
            "path must not be empty",
        ));
    }
    Ok(())
}

fn stat_path(path: &Path, follow_symlinks: bool) -> Result<FsMetadata, FsError> {
    ensure_non_empty(path)?;
    let meta = if follow_symlinks {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
    .map_err(|err| FsError::from_io(&err))?;
    let modified_unix_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    Ok(FsMetadata {
        is_file: meta.is_file(),
        is_dir: meta.is_dir(),
        is_symlink: meta.file_type().is_symlink(),
        len: meta.len(),
        modified_unix_ms,
        readonly: meta.permissions().readonly(),
    })
}

fn read_file(path: &Path, max_bytes: Option<u64>) -> Result<FsResponse, FsError> {
    ensure_non_empty(path)?;
    let limit = max_bytes.unwrap_or(MAX_READ_BYTES).min(MAX_READ_BYTES);
    let file = File::open(path).map_err(|err| FsError::from_io(&err))?;
    let mut data = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|err| FsError::from_io(&err))?;
    let truncated = (data.len() as u64) > limit;
    if truncated {
        data.truncate(limit as usize);
    }
    Ok(FsResponse::Bytes { data, truncated })
}

fn list_dir(path: &Path) -> Result<Vec<FsDirEntry>, FsError> {
    ensure_non_empty(path)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(path).map_err(|err| FsError::from_io(&err))? {
        let entry = item.map_err(|err| FsError::from_io(&err))?;
        let file_type = entry.file_type().map_err(|err| FsError::from_io(&err))?;
        entries.push(FsDirEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: file_type.is_dir(),
            is_file: file_type.is_file(),
            is_symlink: file_type.is_symlink(),
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

fn write_atomic(path: &Path, bytes: &[u8], create_parents: bool) -> Result<(), FsError> {
    ensure_non_empty(path)?;
    if bytes.len() > super::MAX_FRAME_BYTES {
        return Err(FsError::new(
            FsErrorKind::LimitExceeded,
            format!("payload size {} exceeds limit", bytes.len()),
        ));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if create_parents {
        fs::create_dir_all(parent).map_err(|err| FsError::from_io(&err))?;
    }
    let existing_perms = fs::symlink_metadata(path)
        .ok()
        .map(|meta| meta.permissions());

    let (tmp_path, mut tmp_file) = create_temp_file(parent)?;
    let write_res = (|| -> io::Result<()> {
        tmp_file.write_all(bytes)?;
        tmp_file.sync_all()?;
        if let Some(perms) = existing_perms {
            let _ = tmp_file.set_permissions(perms);
        }
        drop(tmp_file);
        fs::rename(&tmp_path, path)
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(FsError::from_io(&err));
    }
    Ok(())
}

fn create_temp_file(parent: &Path) -> Result<(PathBuf, File), FsError> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".qaqh-fs-tmp-{pid}-{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(FsError::from_io(&err)),
        }
    }
    Err(FsError::new(
        FsErrorKind::AlreadyExists,
        "failed to allocate unique temp file for atomic write",
    ))
}

fn walk(root: &Path, max_depth: Option<u32>, max_entries: Option<usize>) -> Result<FsResponse, FsError> {
    ensure_non_empty(root)?;
    let limit = max_entries.unwrap_or(MAX_WALK_ENTRIES).min(MAX_WALK_ENTRIES);
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), 0u32)];

    while let Some((dir, depth)) = stack.pop() {
        if let Some(max_d) = max_depth
            && depth > max_d
        {
            continue;
        }
        let read_dir = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied && dir != root => {
                // Protected subtrees (e.g. `.git`/`.qaqh` mounted `0000` inside
                // the sandbox) should not abort a workspace-wide walk.
                continue;
            }
            Err(err) => return Err(FsError::from_io(&err)),
        };
        let mut children: Vec<(PathBuf, bool, bool, u64)> = Vec::new();
        for item in read_dir {
            let entry = item.map_err(|err| FsError::from_io(&err))?;
            let path = entry.path();
            let ft = entry.file_type().map_err(|err| FsError::from_io(&err))?;
            if ft.is_symlink() {
                continue;
            }
            let is_dir = ft.is_dir();
            let len = if is_dir {
                0
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            };
            children.push((path, is_dir, ft.is_file(), len));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));

        let mut subdirs = Vec::new();
        for (path, is_dir, is_file, len) in children {
            if !is_dir && !is_file {
                continue;
            }
            if entries.len() >= limit {
                truncated = true;
                return Ok(FsResponse::WalkEntries { entries, truncated });
            }
            entries.push(FsWalkEntry {
                path: path.clone(),
                is_dir,
                len,
            });
            if is_dir && max_depth.is_none_or(|d| depth < d) {
                subdirs.push((path, depth + 1));
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    Ok(FsResponse::WalkEntries { entries, truncated })
}

fn grep(
    root: &Path,
    needle: &str,
    case_sensitive: bool,
    max_matches: Option<usize>,
) -> Result<FsResponse, FsError> {
    ensure_non_empty(root)?;
    if needle.is_empty() {
        return Err(FsError::new(
            FsErrorKind::InvalidInput,
            "grep needle must not be empty",
        ));
    }
    let limit = max_matches.unwrap_or(MAX_GREP_MATCHES).min(MAX_GREP_MATCHES);
    let needle_folded = if case_sensitive {
        needle.to_owned()
    } else {
        needle.to_lowercase()
    };

    let mut matches = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = fs::symlink_metadata(&path).map_err(|err| FsError::from_io(&err))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let read_dir = match fs::read_dir(&path) {
                Ok(rd) => rd,
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied && path != root => {
                    continue;
                }
                Err(err) => return Err(FsError::from_io(&err)),
            };
            let mut sub = Vec::new();
            for item in read_dir {
                let entry = item.map_err(|err| FsError::from_io(&err))?;
                sub.push(entry.path());
            }
            sub.sort();
            for p in sub.into_iter().rev() {
                stack.push(p);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_GREP_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let probe_len = bytes.len().min(8192);
        if bytes[..probe_len].contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        for (idx, line) in text.lines().enumerate() {
            let hit = if case_sensitive {
                line.contains(needle)
            } else {
                line.to_lowercase().contains(&needle_folded)
            };
            if hit {
                if matches.len() >= limit {
                    return Ok(FsResponse::GrepMatches {
                        matches,
                        truncated: true,
                    });
                }
                matches.push(FsGrepMatch {
                    path: path.clone(),
                    line: (idx + 1) as u64,
                    text: line.to_owned(),
                });
            }
        }
    }

    Ok(FsResponse::GrepMatches {
        matches,
        truncated: false,
    })
}
