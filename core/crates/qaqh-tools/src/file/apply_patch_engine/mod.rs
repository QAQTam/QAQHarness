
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

pub(crate) fn resolve_workspace_path(cwd: &Path, path: &Path) -> Result<PathBuf, EngineError> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };

    let joined = {
        use crate::file::permission::normalize_lexically;
        normalize_lexically(&joined)
    };

    if let Ok(meta) = std::fs::symlink_metadata(&joined)
        && meta.file_type().is_symlink()
    {
        let target = std::fs::read_link(&joined)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "<unresolved>".to_string());
        return Err(EngineError::SymlinkTarget {
            path: joined.to_string_lossy().to_string(),
            target,
        });
    }

    let abs = if joined.exists() {
        joined.canonicalize().unwrap_or(joined.clone())
    } else {
        match joined.parent() {
            Some(parent) if parent.exists() => {
                let canon_parent = parent
                    .canonicalize()
                    .unwrap_or_else(|_| parent.to_path_buf());
                canon_parent.join(joined.file_name().unwrap_or_default())
            }
            _ => joined.clone(),
        }
    };
    let cwd_abs = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());

    let strip_verbatim = qaqh_config::platform::strip_verbatim;

    let lexically_inside = strip_verbatim(&joined).starts_with(strip_verbatim(&cwd_abs));
    if lexically_inside && !strip_verbatim(&abs).starts_with(strip_verbatim(&cwd_abs)) {
        return Err(EngineError::PathOutsideWorkspace {
            path: joined.to_string_lossy().to_string(),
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
        if let Err(err) = commit_prepared_hunk(item, &mut outcome) {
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

fn commit_prepared_hunk(
    item: &PreparedHunk,
    outcome: &mut ApplyOutcome,
) -> Result<(), EngineError> {
    match item {
        PreparedHunk::Add {
            affected_path,
            resolved,
            old,
            contents,
        } => {
            write_file_with_missing_parent_retry(resolved, contents.as_bytes())?;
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
            let final_resolved = if let Some(dest) = dest_resolved {
                write_file_with_missing_parent_retry(dest, new_contents.as_bytes())?;
                std::fs::remove_file(src_resolved).map_err(|e| EngineError::Io {
                    context: format!(
                        "Failed to remove original {}",
                        src_resolved.to_string_lossy()
                    ),
                    source: e,
                })?;
                dest
            } else {
                std::fs::write(src_resolved, new_contents.as_bytes()).map_err(|e| {
                    EngineError::Io {
                        context: format!(
                            "Failed to write file {}",
                            src_resolved.to_string_lossy()
                        ),
                        source: e,
                    }
                })?;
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

fn write_file_with_missing_parent_retry(path: &Path, contents: &[u8]) -> Result<(), EngineError> {
    match std::fs::write(path, contents) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| EngineError::Io {
                    context: format!(
                        "Failed to create parent directories for {}",
                        path.to_string_lossy()
                    ),
                    source: e,
                })?;
            }
            std::fs::write(path, contents).map_err(|e| EngineError::Io {
                context: format!("Failed to write file {}", path.to_string_lossy()),
                source: e,
            })
        }
        Err(err) => Err(EngineError::Io {
            context: format!("Failed to write file {}", path.to_string_lossy()),
            source: err,
        }),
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
}
