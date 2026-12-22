
mod file_update;
mod parser;
mod seek_sequence;
mod streaming_parser;
mod text_file;

use std::fmt;
use std::path::{Path, PathBuf};

pub use file_update::{AppliedPatch, derive_new_contents_from_chunks};
pub use parser::{Hunk, ParseError, UpdateFileChunk, parse_patch, patch_stats};
pub use streaming_parser::{PatchStats, StreamingPatchParser};

#[derive(Debug)]
pub enum EngineError {
    Parse(ParseError),
    Io {
        context: String,
        source: std::io::Error,
    },
    Compute(String),
    EmptyPatch,

    PathOutsideWorkspace {
        path: String,
    },

    SymlinkTarget {
        path: String,
        target: String,
    },

    DuplicatePath {
        path: String,
        detail: String,
    },

    WouldOverwrite {
        path: String,
    },

    Partial {
        error: Box<EngineError>,
        applied: Vec<String>,
        not_applied: Vec<String>,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Parse(e) => write!(f, "{e}"),
            EngineError::Io { context, source } => write!(f, "{context}: {source}"),
            EngineError::Compute(msg) => write!(f, "{msg}"),
            EngineError::EmptyPatch => write!(f, "no changes to apply"),
            EngineError::PathOutsideWorkspace { path } => {
                write!(f, "patch path resolves outside the workspace: {path}")
            }
            EngineError::SymlinkTarget { path, target } => write!(
                f,
                "refusing to patch '{path}': it is a symbolic link to '{target}'; use the target path directly"
            ),
            EngineError::DuplicatePath { path, detail } => write!(
                f,
                "multiple operations target the same resolved path: {path}; {detail}"
            ),
            EngineError::WouldOverwrite { path } => {
                write!(f, "Add File target already exists: {path}")
            }
            EngineError::Partial {
                error,
                applied,
                not_applied,
            } => write!(
                f,
                "{error}\nNOTE: hunks are applied one at a time and are NOT atomic — already applied: {}; not applied: {}. Fix and re-send ONLY the failed part, or verify the already-applied files with `git diff`/read before re-sending.",
                applied.join(", "),
                not_applied.join(", ")
            ),
        }
    }
}

impl EngineError {

    fn with_partial(self, applied: Vec<String>, not_applied: Vec<String>) -> Self {
        if applied.is_empty() {
            self
        } else {
            EngineError::Partial {
                error: Box::new(self),
                applied,
                not_applied,
            }
        }
    }
}

impl From<ParseError> for EngineError {
    fn from(e: ParseError) -> Self {
        EngineError::Parse(e)
    }
}

impl From<std::io::Error> for EngineError {
    fn from(err: std::io::Error) -> Self {
        EngineError::Io {
            context: "I/O error".to_string(),
            source: err,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct AffectedPaths {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
}

impl AffectedPaths {
    pub fn all(&self) -> impl Iterator<Item = &String> {
        self.added.iter().chain(&self.modified).chain(&self.deleted)
    }
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileDelta {
    pub path: String,

    pub resolved_path: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ApplyOutcome {
    pub affected: AffectedPaths,
    pub deltas: Vec<FileDelta>,

    pub ambiguity_warnings: Vec<String>,
}

fn validate_parent_steps(cwd: &Path, path: &Path) -> Result<(), EngineError> {
    use std::path::Component;

    // Codex 658c5dcb97：在词法归一之前逐分量检查 `..` 擦除的父目录——
    // 1) 拒绝 `missing/../src`（防止缺失目录被静默折叠后继续改写 `src`）；
    // 2) 若 `..` 跨越 symlink / Windows 重解析点导致物理父目录与词法父目录不一致，拒绝歧义穿越。
    let mut cursor = if path.is_absolute() {
        PathBuf::new()
    } else {
        cwd.to_path_buf()
    };
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => cursor.push(prefix.as_os_str()),
            Component::RootDir => cursor.push(component.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => cursor.push(part),
            Component::ParentDir => {
                let checked = qaqh_config::platform::strip_trailing_separators(&cursor);
                if checked.as_os_str().is_empty() {
                    return Err(EngineError::Compute(format!(
                        "Invalid '..' traversal in path '{}'",
                        path.display()
                    )));
                }
                let meta = std::fs::symlink_metadata(&checked).map_err(|source| EngineError::Io {
                    context: format!(
                        "Parent directory does not exist or cannot be inspected before '..': {}",
                        checked.display()
                    ),
                    source,
                })?;
                if !meta.is_dir() && !meta.file_type().is_symlink() {
                    return Err(EngineError::Compute(format!(
                        "Parent path before '..' is not a directory: {}",
                        checked.display()
                    )));
                }
                if qaqh_config::platform::reject_link_or_reparse(&checked).is_err() {
                    return Err(EngineError::Compute(format!(
                        "Ambiguous '..' traversal through symlink or reparse directory '{}'. Retry with an absolute path.",
                        checked.display()
                    )));
                }
                if let (Some(lex_parent), Ok(phys)) =
                    (checked.parent(), std::fs::canonicalize(&checked))
                    && let Ok(lex_parent_canon) = std::fs::canonicalize(lex_parent)
                    && let Some(phys_parent) = phys.parent()
                    && !crate::file::permission::path_within_dir(phys_parent, &lex_parent_canon)
                {
                    return Err(EngineError::Compute(format!(
                        "Ambiguous '..' parent of '{}'. Retry with an absolute path.",
                        checked.display()
                    )));
                }
                cursor.push("..");
                cursor = crate::file::permission::normalize_lexically(&cursor);
            }
        }
    }
    Ok(())
}

fn canonicalize_deepest_existing(path: &Path) -> PathBuf {
    let mut cursor = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        if cursor.exists() {
            let mut resolved = cursor.canonicalize().unwrap_or(cursor);
            for part in missing.into_iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        let Some(name) = cursor.file_name().map(std::ffi::OsStr::to_os_string) else {
            return path.to_path_buf();
        };
        missing.push(name);
        if !cursor.pop() {
            return path.to_path_buf();
        }
    }
}

fn has_link_or_reparse_ancestor_within(root: &Path, path: &Path) -> Option<PathBuf> {
    let mut cursor = path.to_path_buf();
    loop {
        if cursor.as_os_str().is_empty() {
            return None;
        }
        if crate::file::permission::path_within_dir(&cursor, root) && cursor != root {
            if std::fs::symlink_metadata(&cursor).is_ok()
                && qaqh_config::platform::reject_link_or_reparse(&cursor).is_err()
            {
                return Some(cursor);
            }
        }
        if cursor == root || !cursor.pop() {
            return None;
        }
    }
}

pub(crate) fn resolve_workspace_path(cwd: &Path, path: &Path) -> Result<PathBuf, EngineError> {
    validate_parent_steps(cwd, path)?;

    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };

    let joined = qaqh_config::platform::strip_trailing_separators(
        &crate::file::permission::normalize_lexically(&joined),
    );

    if let Ok(meta) = std::fs::symlink_metadata(&joined)
        && (meta.file_type().is_symlink()
            || qaqh_config::platform::reject_link_or_reparse(&joined).is_err())
    {
        let target = std::fs::read_link(&joined)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "<reparse-or-unresolved>".to_string());
        return Err(EngineError::SymlinkTarget {
            path: joined.to_string_lossy().to_string(),
            target,
        });
    }

    // Codex e3e5ad2847：向上遍历所有缺失层级至最深已存在祖先（而非仅检查 parent() 一级），
    // 堵死 `Add File` / `Move to` 在 `escape/new/nested.txt` 场景下跳过 canonicalize 越界创建目录。
    let abs = canonicalize_deepest_existing(&joined);
    let cwd_abs = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());

    let lexically_inside = crate::file::permission::path_within_dir(&joined, cwd)
        || crate::file::permission::path_within_dir(&joined, &cwd_abs);
    let abs_inside = crate::file::permission::path_within_dir(&abs, &cwd_abs);
    if lexically_inside && !abs_inside {
        return Err(EngineError::PathOutsideWorkspace {
            path: joined.to_string_lossy().to_string(),
        });
    }
    if lexically_inside && let Some(link) = has_link_or_reparse_ancestor_within(&cwd_abs, &joined) {
        let target = std::fs::read_link(&link)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "<reparse-or-unresolved>".to_string());
        return Err(EngineError::SymlinkTarget {
            path: link.to_string_lossy().to_string(),
            target,
        });
    }
    Ok(abs)
}

enum PreparedHunk {
    Add {
        affected_path: String,
        resolved: PathBuf,
        old: Option<String>,
        contents: String,
    },
    Delete {
        affected_path: String,
        resolved: PathBuf,
        old: Option<String>,
    },
    Update {
        affected_path: String,
        src_resolved: PathBuf,
        dest_resolved: Option<PathBuf>,
        original_contents: String,
        new_contents: String,
    },
}

impl PreparedHunk {
    fn affected_path(&self) -> &str {
        match self {
            PreparedHunk::Add { affected_path, .. }
            | PreparedHunk::Delete { affected_path, .. }
            | PreparedHunk::Update { affected_path, .. } => affected_path,
        }
    }
}

#[derive(Clone, Copy)]
enum HunkOpKind {
    Add,
    Delete,
    Update,
}

fn hunk_op_kind(hunk: &Hunk) -> HunkOpKind {
    match hunk {
        Hunk::AddFile { .. } => HunkOpKind::Add,
        Hunk::DeleteFile { .. } => HunkOpKind::Delete,
        Hunk::UpdateFile { .. } => HunkOpKind::Update,
    }
}

fn check_duplicate_paths(hunks: &[Hunk], cwd: &Path) -> Result<(), EngineError> {

    let mut seen: std::collections::HashMap<String, HunkOpKind> = std::collections::HashMap::new();
    for hunk in hunks {
        let resolved = resolve_workspace_path(cwd, hunk.path())?;
        let key = resolved.to_string_lossy().to_lowercase();
        let op = hunk_op_kind(hunk);
        if let Some(prev) = seen.insert(key, op) {
            let detail = match (prev, op) {
                (HunkOpKind::Delete, HunkOpKind::Add) | (HunkOpKind::Add, HunkOpKind::Delete) => {
                    "do not combine '*** Delete File:' and '*** Add File:' on the same file; to rewrite an existing file wholesale use the 'write' tool or a single '*** Add File:' / '*** Update File:' hunk".to_string()
                }
                (HunkOpKind::Update, HunkOpKind::Update) => {
                    "combine all edits to the same file under a single '*** Update File:' header using multiple '@@' chunks".to_string()
                }
                _ => {
                    "merge them into a single hunk or target distinct paths".to_string()
                }
            };
            return Err(EngineError::DuplicatePath {
                path: resolved.to_string_lossy().to_string(),
                detail,
            });
        }
    }
    Ok(())
}

fn prepare_hunks(
    hunks: &[Hunk],
    cwd: &Path,
) -> Result<(Vec<PreparedHunk>, Vec<String>), EngineError> {
    check_duplicate_paths(hunks, cwd)?;
    let mut prepared = Vec::with_capacity(hunks.len());
    let mut warnings = Vec::new();
    for hunk in hunks {
        let affected_path = hunk.path().to_string_lossy().to_string();
        match hunk {
            Hunk::AddFile { path, contents } => {
                let resolved = resolve_workspace_path(cwd, path)?;
                if std::fs::metadata(&resolved).is_ok_and(|m| m.is_dir()) {
                    return Err(EngineError::Io {
                        context: format!(
                            "Cannot add file {}: path is a directory",
                            resolved.to_string_lossy()
                        ),
                        source: std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "path is a directory",
                        ),
                    });
                }
                if std::fs::metadata(&resolved).is_ok() {
                    return Err(EngineError::WouldOverwrite {
                        path: resolved.to_string_lossy().to_string(),
                    });
                }
                prepared.push(PreparedHunk::Add {
                    affected_path,
                    resolved,
                    old: None,
                    contents: contents.clone(),
                });
            }
            Hunk::DeleteFile { path } => {
                let resolved = resolve_workspace_path(cwd, path)?;
                let old = std::fs::read_to_string(&resolved).ok();
                let meta = std::fs::metadata(&resolved).map_err(|e| EngineError::Io {
                    context: format!("Failed to delete file {}", resolved.to_string_lossy()),
                    source: e,
                })?;
                if meta.is_dir() {
                    return Err(EngineError::Io {
                        context: format!(
                            "Failed to delete file {}: path is a directory",
                            resolved.to_string_lossy()
                        ),
                        source: std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "path is a directory",
                        ),
                    });
                }
                prepared.push(PreparedHunk::Delete {
                    affected_path,
                    resolved,
                    old,
                });
            }
            Hunk::UpdateFile {
                path: src_path,
                move_path,
                chunks,
            } => {
                if move_path.is_none()
                    && chunks.iter().all(|c| {
                        c.old_lines.len() == c.context_line_indices.len()
                            && c.new_lines.len() == c.context_line_indices.len()
                    })
                {
                    return Err(EngineError::Parse(ParseError::InvalidPatchError(format!(
                        "No-op update for '{}': hunk contains only context lines with no '+' or '-' changes",
                        src_path.display()
                    ))));
                }
                let src_resolved = resolve_workspace_path(cwd, src_path)?;
                let dest_resolved = match move_path {
                    Some(dest) => Some(resolve_workspace_path(cwd, dest)?),
                    None => None,
                };
                let applied =
                    derive_new_contents_from_chunks(&src_resolved, chunks).map_err(|e| match e {
                        EngineError::Compute(msg) => EngineError::Compute(format!(
                            "Failed to update file {}: {msg}",
                            src_resolved.to_string_lossy()
                        )),
                        other => other,
                    })?;
                warnings.extend(applied.ambiguity_warnings);
                prepared.push(PreparedHunk::Update {
                    affected_path,
                    src_resolved,
                    dest_resolved,
                    original_contents: applied.original_contents,
                    new_contents: applied.new_contents,
                });
            }
        }
    }
    Ok((prepared, warnings))
}

pub fn apply_patch_engine(patch: &str, cwd: &Path) -> Result<ApplyOutcome, EngineError> {
    let hunks = parse_patch(patch)?.hunks;
    if hunks.is_empty() {
        return Err(EngineError::EmptyPatch);
    }
    let (prepared, ambiguity_warnings) = prepare_hunks(&hunks, cwd)?;
    let mut outcome = ApplyOutcome {
        ambiguity_warnings,
        ..ApplyOutcome::default()
    };
    for (idx, item) in prepared.iter().enumerate() {
        if let Err(err) = commit_prepared_hunk(item, cwd, &mut outcome) {
            let applied = outcome.deltas.iter().map(|d| d.path.clone()).collect();
            let not_applied = prepared[idx..]
                .iter()
                .map(|h| h.affected_path().to_string())
                .collect();
            return Err(err.with_partial(applied, not_applied));
        }
    }
    Ok(outcome)
}

fn recheck_before_commit(cwd: &Path, affected_path: &str) -> Result<PathBuf, EngineError> {
    // Codex e3e5ad2847：落盘前再次校验路径（防 verify/prepare → commit 之间的目录掉包 TOCTOU）。
    resolve_workspace_path(cwd, Path::new(affected_path))
}

fn commit_prepared_hunk(
    item: &PreparedHunk,
    cwd: &Path,
    outcome: &mut ApplyOutcome,
) -> Result<(), EngineError> {
    match item {
        PreparedHunk::Add {
            affected_path,
            resolved,
            old,
            contents,
        } => {
            let _ = recheck_before_commit(cwd, affected_path)?;
            write_file_with_missing_parent_retry(cwd, resolved, contents.as_bytes())?;
            outcome.affected.added.push(affected_path.clone());
            outcome.deltas.push(FileDelta {
                path: affected_path.clone(),
                resolved_path: resolved.to_string_lossy().to_string(),
                old: old.clone(),
                new: Some(contents.clone()),
            });
        }
        PreparedHunk::Delete {
            affected_path,
            resolved,
            old,
        } => {
            let _ = recheck_before_commit(cwd, affected_path)?;
            qaqh_config::platform::reject_link_or_reparse(resolved).map_err(|e| EngineError::Io {
                context: format!("Refusing to delete non-regular or linked path {}", resolved.display()),
                source: e,
            })?;
            std::fs::remove_file(resolved).map_err(|e| EngineError::Io {
                context: format!("Failed to delete file {}", resolved.to_string_lossy()),
                source: e,
            })?;
            outcome.affected.deleted.push(affected_path.clone());
            outcome.deltas.push(FileDelta {
                path: affected_path.clone(),
                resolved_path: resolved.to_string_lossy().to_string(),
                old: old.clone(),
                new: None,
            });
        }
        PreparedHunk::Update {
            affected_path,
            src_resolved,
            dest_resolved,
            original_contents,
            new_contents,
        } => {
            let _ = recheck_before_commit(cwd, affected_path)?;
            let final_resolved = if let Some(dest) = dest_resolved {
                let _ = resolve_workspace_path(cwd, dest)?;
                write_file_with_missing_parent_retry(cwd, dest, new_contents.as_bytes())?;
                qaqh_config::platform::reject_link_or_reparse(src_resolved).map_err(|e| EngineError::Io {
                    context: format!("Refusing to remove linked original {}", src_resolved.display()),
                    source: e,
                })?;
                std::fs::remove_file(src_resolved).map_err(|e| EngineError::Io {
                    context: format!(
                        "Failed to remove original {}",
                        src_resolved.to_string_lossy()
                    ),
                    source: e,
                })?;
                dest
            } else {
                write_file_guarded(src_resolved, new_contents.as_bytes())?;
                src_resolved
            };
            outcome.affected.modified.push(affected_path.clone());
            outcome.deltas.push(FileDelta {
                path: affected_path.clone(),
                resolved_path: final_resolved.to_string_lossy().to_string(),
                old: Some(original_contents.clone()),
                new: Some(new_contents.clone()),
            });
        }
    }
    Ok(())
}

pub fn dry_run_patch_engine(patch: &str, cwd: &Path) -> Result<ApplyOutcome, EngineError> {
    let hunks = parse_patch(patch)?.hunks;
    if hunks.is_empty() {
        return Err(EngineError::EmptyPatch);
    }
    let (prepared, ambiguity_warnings) = prepare_hunks(&hunks, cwd)?;
    let mut outcome = ApplyOutcome {
        ambiguity_warnings,
        ..ApplyOutcome::default()
    };
    for item in prepared {
        match item {
            PreparedHunk::Add {
                affected_path,
                resolved,
                contents,
                ..
            } => {
                outcome.affected.added.push(affected_path.clone());
                outcome.deltas.push(FileDelta {
                    path: affected_path,
                    resolved_path: resolved.to_string_lossy().to_string(),
                    old: None,
                    new: Some(contents),
                });
            }
            PreparedHunk::Delete {
                affected_path,
                resolved,
                old,
            } => {
                outcome.affected.deleted.push(affected_path.clone());
                outcome.deltas.push(FileDelta {
                    path: affected_path,
                    resolved_path: resolved.to_string_lossy().to_string(),
                    old,
                    new: None,
                });
            }
            PreparedHunk::Update {
                affected_path,
                src_resolved,
                dest_resolved,
                original_contents,
                new_contents,
            } => {
                let final_resolved = dest_resolved.as_ref().unwrap_or(&src_resolved);
                outcome.affected.modified.push(affected_path.clone());
                outcome.deltas.push(FileDelta {
                    path: affected_path,
                    resolved_path: final_resolved.to_string_lossy().to_string(),
                    old: Some(original_contents),
                    new: Some(new_contents),
                });
            }
        }
    }
    Ok(outcome)
}

fn write_file_guarded(path: &Path, contents: &[u8]) -> Result<(), EngineError> {
    if std::fs::symlink_metadata(path).is_ok() {
        qaqh_config::platform::reject_link_or_reparse(path).map_err(|e| EngineError::Io {
            context: format!("Refusing to write through symlink or reparse path {}", path.display()),
            source: e,
        })?;
    }
    let text = std::str::from_utf8(contents).map_err(|e| EngineError::Compute(format!(
        "Failed to write non-UTF-8 patch contents to {}: {e}",
        path.display()
    )))?;
    crate::file::file_shared::atomic_write(&path.to_string_lossy(), text).map_err(|e| {
        EngineError::Io {
            context: format!("Failed to write file {}", path.to_string_lossy()),
            source: e,
        }
    })
}

fn write_file_with_missing_parent_retry(
    cwd: &Path,
    path: &Path,
    contents: &[u8],
) -> Result<(), EngineError> {
    match write_file_guarded(path, contents) {
        Ok(()) => Ok(()),
        Err(EngineError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                let cwd_abs = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
                if crate::file::permission::path_within_dir(parent, &cwd_abs)
                    && let Some(link) = has_link_or_reparse_ancestor_within(&cwd_abs, parent)
                {
                    let target = std::fs::read_link(&link)
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|_| "<reparse-or-unresolved>".to_string());
                    return Err(EngineError::SymlinkTarget {
                        path: link.to_string_lossy().to_string(),
                        target,
                    });
                }
                std::fs::create_dir_all(parent).map_err(|e| EngineError::Io {
                    context: format!(
                        "Failed to create parent directories for {}",
                        path.to_string_lossy()
                    ),
                    source: e,
                })?;
            }
            write_file_guarded(path, contents)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn add_file_patch(path: &str) -> String {
        format!("*** Begin Patch\n*** Add File: {path}\n+new\n*** End Patch\n")
    }

    #[test]
    fn add_file_rejects_existing_target_without_writing() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old one\nold two\n").unwrap();
        let err = apply_patch_engine(&add_file_patch("a.txt"), dir.path()).unwrap_err();
        assert!(
            matches!(err, EngineError::WouldOverwrite { .. }),
            "got: {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "old one\nold two\n"
        );
    }

    #[test]
    fn dry_run_reports_would_overwrite_for_existing_add_target() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "old\n").unwrap();
        let err = dry_run_patch_engine(&add_file_patch("a.txt"), dir.path()).unwrap_err();
        assert!(
            matches!(err, EngineError::WouldOverwrite { .. }),
            "got: {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "old\n"
        );
    }

    #[test]
    fn marker_line_is_rejected_as_a_hunk_path() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let cases = [
            "*** Begin Patch\n*** Add File: *** End Patch\n+x\n*** End Patch\n",
            "*** Begin Patch\n*** Delete File: *** End Patch\n*** End Patch\n",
            "*** Begin Patch\n*** Update File: *** End Patch\n@@\n-alpha\n+ALPHA\n*** End Patch\n",
            "*** Begin Patch\n*** Update File: a.txt\n*** Move to: *** End Patch\n@@\n-alpha\n+ALPHA\n*** End Patch\n",
        ];
        for patch in cases {
            let err = apply_patch_engine(patch, dir.path())
                .expect_err(&format!("marker path must be rejected: {patch}"));
            assert!(
                matches!(err, EngineError::Parse(_)),
                "expected a parse error, got: {err:?}"
            );
        }

        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "alpha\n"
        );
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()], "got: {names:?}");
    }

    #[test]
    fn empty_hunk_path_is_a_parse_error() {
        let dir = tempdir().unwrap();
        for patch in [
            "*** Begin Patch\n*** Add File: \n+x\n*** End Patch\n",
            "*** Begin Patch\n*** Delete File: \n*** End Patch\n",
        ] {
            let err = apply_patch_engine(patch, dir.path())
                .expect_err(&format!("empty path must be rejected: {patch}"));
            assert!(
                matches!(err, EngineError::Parse(_)),
                "expected a parse error, got: {err:?}"
            );
        }

        assert!(dir.path().exists());
    }

    #[test]
    fn end_marker_alone_is_a_parse_error() {
        let dir = tempdir().unwrap();
        for patch in [
            "*** End Patch\n+x\n*** End Patch\n",
            "*** Begin Patch\n*** Add File: c.txt\n+x\n*** End Patch\n*** Add File: d.txt\n+y\n*** End Patch\n",
        ] {
            let err = apply_patch_engine(patch, dir.path())
                .expect_err(&format!("must not parse: {patch}"));
            assert!(
                matches!(err, EngineError::Parse(_)),
                "expected a parse error, got: {err:?}"
            );
        }
        assert!(!dir.path().join("c.txt").exists());
        assert!(!dir.path().join("d.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_workspace_accepts_absolute_paths() {
        let dir = tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.txt"), "alpha\n").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n@@\n-alpha\n+ALPHA\n*** End Patch\n",
            real.join("a.txt").display()
        );
        apply_patch_engine(&patch, &link).expect("link cwd + real abs path");
        assert_eq!(
            std::fs::read_to_string(real.join("a.txt")).unwrap(),
            "ALPHA\n"
        );

        let patch = format!(
            "*** Begin Patch\n*** Update File: {}\n@@\n-ALPHA\n+ALPHA2\n*** End Patch\n",
            link.join("a.txt").display()
        );
        apply_patch_engine(&patch, &real).expect("real cwd + link abs path");
        assert_eq!(
            std::fs::read_to_string(real.join("a.txt")).unwrap(),
            "ALPHA2\n"
        );

        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let escape = real.join("escape");
        std::os::unix::fs::symlink(&outside, &escape).unwrap();
        let patch = "*** Begin Patch\n*** Add File: escape/leak.txt\n+x\n*** End Patch\n";
        let err = apply_patch_engine(patch, &real).unwrap_err();
        assert!(
            matches!(err, EngineError::PathOutsideWorkspace { .. }),
            "got: {err:?}"
        );
        assert!(!outside.join("leak.txt").exists());
    }

    #[test]
    fn dry_run_allows_add_of_missing_path() {
        let dir = tempdir().unwrap();
        let outcome = dry_run_patch_engine(&add_file_patch("fresh.txt"), dir.path()).unwrap();
        assert_eq!(outcome.affected.added, vec!["fresh.txt".to_string()]);
        assert!(!dir.path().join("fresh.txt").exists());
    }

    #[test]
    fn cross_workspace_target_applies_after_admission_approval() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("ws");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let patch = format!(
            "*** Begin Patch\n*** Add File: {}\n+cross\n*** End Patch\n",
            outside.join("new.txt").display()
        );
        apply_patch_engine(&patch, &ws)
            .expect("lexically-outside absolute path must apply (admission owns the boundary)");
        assert_eq!(
            std::fs::read_to_string(outside.join("new.txt")).unwrap(),
            "cross\n"
        );

        let escape = "*** Begin Patch\n*** Update File: ../outside/new.txt\n@@\n-cross\n+cross2\n*** End Patch\n";
        apply_patch_engine(escape, &ws)
            .expect("'..' escape is lexically outside → admission-approved write applies");
        assert_eq!(
            std::fs::read_to_string(outside.join("new.txt")).unwrap(),
            "cross2\n"
        );
    }

    #[test]
    fn patch_stats_accepts_exactly_what_parse_patch_accepts() {
        let cases = [
            add_file_patch("a.txt"),

            "<<'EOF'\n*** Begin Patch\n*** Add File: a.txt\n+x\n*** End Patch\nEOF\n".to_string(),
            "*** Begin Patch\n*** Add File: a.txt\n+x\n".to_string(),
            "not a patch at all".to_string(),
            String::new(),
        ];
        for patch in &cases {
            assert_eq!(
                patch_stats(patch).is_ok(),
                parse_patch(patch).is_ok(),
                "stats/parse disagree on: {patch:?}"
            );
        }
        let stats = patch_stats(&add_file_patch("a.txt")).unwrap();
        assert_eq!(
            (
                stats.lines_added,
                stats.files_created,
                stats.single_path.as_deref()
            ),
            (1, 1, Some(Path::new("a.txt")))
        );
    }

    #[test]
    fn no_match_on_later_hunk_leaves_earlier_files_untouched() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
        let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-alpha
+ALPHA
*** Update File: b.txt
@@
-ABSENT
+whatever
*** End Patch
";
        let err = apply_patch_engine(patch, dir.path()).unwrap_err();
        assert!(
            matches!(err, EngineError::Compute(_)),
            "expected plain Compute (zero partial writes), got {err:?}"
        );

        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "alpha\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "beta\n"
        );
    }

    #[test]
    fn first_hunk_failure_is_not_wrapped() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let patch =
            "*** Begin Patch\n*** Update File: a.txt\n@@\n-ABSENT\n+whatever\n*** End Patch\n";
        let err = apply_patch_engine(patch, dir.path()).unwrap_err();
        assert!(
            matches!(err, EngineError::Compute(_)),
            "expected plain Compute, got {err:?}"
        );
    }

    #[test]
    fn crlf_file_preserves_line_endings() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("crlf.txt"), "alpha\r\nbeta\r\n").unwrap();
        let patch =
            "*** Begin Patch\n*** Update File: crlf.txt\n@@\n-alpha\n+ALPHA\n*** End Patch\n";
        apply_patch_engine(patch, dir.path()).expect("apply ok");
        assert_eq!(
            std::fs::read(dir.path().join("crlf.txt")).unwrap(),
            b"ALPHA\r\nbeta\r\n",
            "untouched line keeps CRLF; replaced segment uses the file's preferred ending"
        );
    }

    #[test]
    fn eof_pure_addition_lands_after_last_real_line() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("eof.txt"), "one\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: eof.txt\n@@\n+two\n*** End Patch\n";
        apply_patch_engine(patch, dir.path()).expect("apply ok");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("eof.txt")).unwrap(),
            "one\ntwo\n"
        );
    }

    #[test]
    fn duplicate_resolved_paths_are_rejected() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("duplicate.txt"), "before\n").unwrap();
        let patch = "*** Begin Patch\n*** Update File: duplicate.txt\n@@\n-before\n+first\n*** Update File: ./duplicate.txt\n@@\n-before\n+second\n*** End Patch\n";
        let err = apply_patch_engine(patch, dir.path()).unwrap_err();
        match err {
            EngineError::DuplicatePath { path, detail } => {
                assert!(path.contains("duplicate.txt"), "path: {path}");
                assert!(detail.contains("@@"), "detail: {detail}");
            }
            other => panic!("expected DuplicatePath, got {other:?}"),
        }

        assert_eq!(
            std::fs::read_to_string(dir.path().join("duplicate.txt")).unwrap(),
            "before\n"
        );
    }

    #[test]
    fn compute_and_parse_errors_report_actionable_diagnostics() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("app.rs"),
            "fn first() {\n    let alpha = 1;\n}\nfn second() {\n    let beta = 2;\n}\n",
        )
        .unwrap();

        let bad_line = "*** Begin Patch\n*** Update File: app.rs\n@@\n-    let alpha = 999;\n+    let alpha = 2;\n*** End Patch\n";
        let err = apply_patch_engine(bad_line, dir.path()).unwrap_err().to_string();
        assert!(err.contains("closest match:"), "missing closest match: {err}");
        assert!(err.contains("+    let alpha = 1;"), "missing actual line in diff: {err}");

        let out_of_order = "*** Begin Patch\n*** Update File: app.rs\n@@\n-    let beta = 2;\n+    let beta = 3;\n@@\n-    let alpha = 1;\n+    let alpha = 2;\n*** End Patch\n";
        let err = apply_patch_engine(out_of_order, dir.path()).unwrap_err().to_string();
        assert!(
            err.contains("chunk 2/2") && err.contains("top-to-bottom file order"),
            "should diagnose out-of-order chunk: {err}"
        );

        let unified_hdr = "*** Begin Patch\n*** Update File: app.rs\n@@ -1,3 +1,3 @@\n-fn first() {\n+fn first_v2() {\n*** End Patch\n";
        let err = apply_patch_engine(unified_hdr, dir.path()).unwrap_err().to_string();
        assert!(
            err.contains("Unified diff line-number header"),
            "should diagnose unified diff header: {err}"
        );

        let missing_plus = "*** Begin Patch\n*** Add File: fresh.rs\nfn oops() {}\n*** End Patch\n";
        let err = apply_patch_engine(missing_plus, dir.path()).unwrap_err().to_string();
        assert!(
            err.contains("must start with '+'"),
            "should diagnose missing '+' in Add File: {err}"
        );

        let fenced = "```diff\n*** Begin Patch\n*** Update File: app.rs\n@@\n-x\n+y\n*** End Patch\n```\n";
        let err = apply_patch_engine(fenced, dir.path()).unwrap_err().to_string();
        assert!(err.contains("Markdown code fences"), "fenced: {err}");
        assert!(!err.contains("invalid patch: invalid patch:"), "no double prefix: {err}");

        let unprefixed = "*** Begin Patch\n*** Update File: app.rs\n@@\n fn first() {\n-    let alpha = 1;\n+    let alpha = 2;\n}\n*** End Patch\n";
        let err = apply_patch_engine(unprefixed, dir.path()).unwrap_err().to_string();
        assert!(err.contains("must start with a single space"), "unprefixed: {err}");

        let dup_at = "*** Begin Patch\n*** Update File: app.rs\n@@\n@@\n-    let alpha = 1;\n+    let alpha = 2;\n*** End Patch\n";
        let err = apply_patch_engine(dup_at, dir.path()).unwrap_err().to_string();
        assert!(err.contains("Previous '@@' chunk is empty"), "dup_at: {err}");

        let del_add = "*** Begin Patch\n*** Delete File: app.rs\n*** Add File: app.rs\n+new\n*** End Patch\n";
        let err = apply_patch_engine(del_add, dir.path()).unwrap_err().to_string();
        assert!(err.contains("use the 'write' tool"), "del_add: {err}");

        std::fs::write(dir.path().join("dup.rs"), "let x = 1;\nlet y = 2;\nlet x = 1;\n").unwrap();
        let amb = "*** Begin Patch\n*** Update File: dup.rs\n@@\n-let x = 1;\n+let x = 9;\n*** End Patch\n";
        let out = apply_patch_engine(amb, dir.path()).expect("applies to first match");
        assert_eq!(out.ambiguity_warnings.len(), 1, "warnings: {:?}", out.ambiguity_warnings);
        assert!(out.ambiguity_warnings[0].contains("first at L1") && out.ambiguity_warnings[0].contains("another at L3"));
    }

    #[cfg(windows)]
    #[test]
    fn multi_level_missing_parent_under_junction_is_rejected_windows() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("ws");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(ws.join("src.txt"), "hello\n").unwrap();
        let escape = ws.join("escape");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&escape)
            .arg(&outside)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");

        let add_patch = "*** Begin Patch\n*** Add File: escape/new/nested.txt\n+leak\n*** End Patch\n";
        assert!(
            apply_patch_engine(add_patch, &ws).is_err(),
            "Add File through escaping junction with missing nested parents must fail"
        );
        assert!(
            !outside.join("new").exists(),
            "must not create dirs outside workspace through junction"
        );

        let move_patch = "*** Begin Patch\n*** Update File: src.txt\n*** Move to: escape/new/moved.txt\n@@\n-hello\n+HI\n*** End Patch\n";
        assert!(
            apply_patch_engine(move_patch, &ws).is_err(),
            "Move to through escaping junction with missing nested parents must fail"
        );
        assert!(
            !outside.join("new").exists(),
            "Move must not create dirs outside workspace through junction"
        );
        assert!(ws.join("src.txt").exists(), "original file must remain intact");
    }

    #[test]
    fn missing_dir_followed_by_parent_traversal_is_rejected() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("src/a.txt"), "ok\n").unwrap();

        let patch = "*** Begin Patch\n*** Update File: missing/../src/a.txt\n@@\n-ok\n+bad\n*** End Patch\n";
        assert!(
            apply_patch_engine(patch, &ws).is_err(),
            "missing/../src must not silently collapse to src (codex 658c5dcb97)"
        );
        assert_eq!(std::fs::read_to_string(ws.join("src/a.txt")).unwrap(), "ok\n");
    }

    #[cfg(windows)]
    #[test]
    fn symlinked_cwd_ambiguous_parent_traversal_is_rejected_windows() {
        let dir = tempdir().unwrap();
        let real = dir.path().join("a").join("real");
        let link = dir.path().join("link");
        let real_parent_target = dir.path().join("a").join("sibling.txt");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(&real_parent_target, "real-sibling\n").unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "mklink /J failed: {status}");

        let patch = "*** Begin Patch\n*** Update File: ../sibling.txt\n@@\n-real-sibling\n+pwned\n*** End Patch\n";
        assert!(
            apply_patch_engine(patch, &link).is_err(),
            "ambiguous '..' from junction cwd must be rejected (codex 658c5dcb97)"
        );
        assert_eq!(
            std::fs::read_to_string(&real_parent_target).unwrap(),
            "real-sibling\n"
        );
    }
}
