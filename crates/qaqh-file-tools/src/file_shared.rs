
use std::io::Write;
use std::path::Path;

pub const READ_MAX_LINES: usize = 400;
pub const READ_MAX_CHARS: usize = 24_000;

pub const READ_MAX_LINE_CHARS: usize = 2_000;

pub const READ_MAX_BYTES: u64 = 8 * 1024 * 1024;

pub fn content_hash(content: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(content.as_bytes()))
}

pub fn atomic_write(path: &str, content: &str) -> std::io::Result<()> {
    let target = Path::new(path);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    temp.flush()?;
    temp.as_file().sync_all()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode_perms = match std::fs::metadata(target) {
            Ok(meta) => meta.permissions(),
            Err(_) => std::fs::Permissions::from_mode(0o644),
        };
        temp.as_file().set_permissions(mode_perms)?;
    }
    temp.persist(target).map_err(|error| error.error)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    Lf,
    Crlf,
}

impl Ending {
    pub fn as_str(self) -> &'static str {
        match self {
            Ending::Lf => "\n",
            Ending::Crlf => "\r\n",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineEndings {

    pub preferred: Ending,

    pub mixed: bool,
}

pub fn normalize_newlines(content: &str) -> (String, LineEndings) {
    let mut lf = String::with_capacity(content.len());
    let mut crlf = 0usize;
    let mut other_lf = 0usize;
    let mut lone_cr = 0usize;
    let mut chars = content.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    crlf += 1;
                } else {
                    lone_cr += 1;
                }
                lf.push('\n');
            }
            '\n' => {
                other_lf += 1;
                lf.push('\n');
            }
            c => lf.push(c),
        }
    }
    let lf_total = crlf + lone_cr + other_lf;
    let endings = if lf_total == 0 || crlf == 0 {
        LineEndings {
            preferred: Ending::Lf,
            mixed: false,
        }
    } else if crlf == lf_total {
        LineEndings {
            preferred: Ending::Crlf,
            mixed: false,
        }
    } else {
        LineEndings {
            preferred: if crlf * 2 >= lf_total {
                Ending::Crlf
            } else {
                Ending::Lf
            },
            mixed: true,
        }
    };
    (lf, endings)
}

#[derive(Debug)]
pub struct LineIndex<'a> {
    lines: Vec<&'a str>,
    byte_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub fn new(content: &'a str) -> Self {
        let mut lines: Vec<&'a str> = content.split('\n').collect();
        if content.ends_with('\n') {
            lines.pop();
        }
        let mut byte_starts = Vec::with_capacity(lines.len());
        let mut start = 0usize;
        for line in &lines {
            byte_starts.push(start);
            start += line.len() + 1;
        }
        Self { lines, byte_starts }
    }

    pub fn lines(&self) -> &[&'a str] {
        &self.lines
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn line_of_byte(&self, byte: usize) -> usize {
        self.byte_starts.partition_point(|&s| s <= byte).max(1)
    }
}

pub fn raw_offset_for_lf_offset(raw: &str, lf_offset: usize) -> Option<usize> {
    let mut lf_bytes = 0usize;
    let mut iter = raw.char_indices().peekable();
    while let Some((raw_i, ch)) = iter.next() {
        if lf_bytes == lf_offset {
            return Some(raw_i);
        }
        let consumed = if ch == '\r' {
            if iter.peek().is_some_and(|(_, next)| *next == '\n') {
                iter.next();
            }
            1
        } else {
            ch.len_utf8()
        };
        lf_bytes += consumed;
    }
    (lf_bytes == lf_offset).then_some(raw.len())
}

pub fn ending_at(raw: &str, raw_pos: usize) -> Option<Ending> {
    let rest = raw.get(raw_pos..)?;
    for (i, b) in rest.bytes().enumerate() {
        match b {
            b'\r' => {
                return if rest.as_bytes().get(i + 1) == Some(&b'\n') {
                    Some(Ending::Crlf)
                } else {
                    Some(Ending::Lf)
                };
            }
            b'\n' => return Some(Ending::Lf),
            _ => {}
        }
    }
    None
}

#[derive(Debug)]
pub enum PathGuardError {

    DevicePath(String),

    Symlink { path: String, target: String },

    NotRegular { path: String, kind: &'static str },
}

impl PathGuardError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::DevicePath(_) => "unsupported_path",
            Self::Symlink { .. } => "symlink_target",
            Self::NotRegular { .. } => "unsupported_file_type",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::DevicePath(path) => {
                format!("'{path}' is a reserved device name or device namespace path")
            }
            Self::Symlink { path, target } => format!(
                "'{path}' is a symbolic link to '{target}'; refusing to replace or write through it — use the target path directly"
            ),
            Self::NotRegular { path, kind } => {
                format!("'{path}' is not a regular file ({kind}); only regular files are supported")
            }
        }
    }

    pub fn hint(&self) -> Option<String> {
        match self {
            Self::DevicePath(_) => None,
            Self::Symlink { .. } => {
                Some("Resolve the link and retry with the real target path.".to_string())
            }
            Self::NotRegular { .. } => {
                Some("Use exec for devices/pipes, or read a regular file.".to_string())
            }
        }
    }
}

fn file_kind(meta: &std::fs::Metadata) -> &'static str {
    let ft = meta.file_type();
    if ft.is_dir() {
        "directory"
    } else if ft.is_symlink() {
        "symlink"
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            if ft.is_char_device() {
                "character device"
            } else if ft.is_block_device() {
                "block device"
            } else if ft.is_fifo() {
                "fifo"
            } else if ft.is_socket() {
                "socket"
            } else {
                "special file"
            }
        }
        #[cfg(not(unix))]
        {
            "special file"
        }
    }
}

pub fn is_windows_reserved_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches([' ', '.']);
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (upper.len() == 4
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.as_bytes()[3].is_ascii_digit()
        && upper.as_bytes()[3] != b'0')
}

fn reject_device_path(path: &str) -> Result<(), PathGuardError> {
    if !cfg!(windows) {
        return Ok(());
    }
    if path.starts_with(r"\\.\") || path.starts_with(r"\\?\GLOBALROOT") {
        return Err(PathGuardError::DevicePath(path.to_string()));
    }
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if is_windows_reserved_name(name) {
        return Err(PathGuardError::DevicePath(path.to_string()));
    }
    Ok(())
}

pub fn ensure_readable_regular_file(path: &str) -> Result<(), PathGuardError> {
    reject_device_path(path)?;
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(meta) => Err(PathGuardError::NotRegular {
            path: path.to_string(),
            kind: file_kind(&meta),
        }),
        Err(_) => Ok(()),
    }
}

pub fn ensure_writable_regular_target(path: &str) -> Result<(), PathGuardError> {
    reject_device_path(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = std::fs::read_link(path)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| "<unresolved>".to_string());
            Err(PathGuardError::Symlink {
                path: path.to_string(),
                target,
            })
        }
        Ok(meta) if !meta.is_file() => Err(PathGuardError::NotRegular {
            path: path.to_string(),
            kind: file_kind(&meta),
        }),
        Ok(_) => Ok(()),
        Err(_) => Ok(()),
    }
}

pub fn unified_diff(before: &str, after: &str, path: &str) -> String {
    use similar::TextDiff;

    if before == after {
        return String::new();
    }
    let (from, to) = diff_header_labels(path);
    let diff = TextDiff::from_lines(before, after);
    diff.unified_diff()
        .context_radius(3)
        .header(&from, &to)
        .to_string()
}

fn diff_header_labels(path: &str) -> (String, String) {
    if is_absolute_path(path) {
        (path.to_string(), path.to_string())
    } else {
        (format!("a/{path}"), format!("b/{path}"))
    }
}

fn is_absolute_path(path: &str) -> bool {
    Path::new(path).is_absolute()

        || path.starts_with('/')
        || path.starts_with('\\')
        || matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

pub fn diff_stats_between(before: &str, after: &str) -> (u32, u32, u32) {
    use similar::DiffTag;
    let diff = similar::TextDiff::from_lines(before, after);
    let mut added = 0u32;
    let mut removed = 0u32;
    let mut first_line = 1u32;
    let mut got_change = false;
    for op in diff.ops() {
        if op.tag() == DiffTag::Equal {
            continue;
        }
        if !got_change {
            first_line = op.old_range().start as u32 + 1;
            got_change = true;
        }
        match op.tag() {
            DiffTag::Insert => added += op.new_range().len() as u32,
            DiffTag::Delete => removed += op.old_range().len() as u32,
            DiffTag::Replace => {
                added += op.new_range().len() as u32;
                removed += op.old_range().len() as u32;
            }
            DiffTag::Equal => {}
        }
    }
    (added, removed, first_line)
}

pub fn is_binary_read_error(err: &str) -> bool {
    err.contains("valid UTF-8")
        || err.contains("utf8")
        || err.contains("utf-8")
        || err.contains("UTF-8")
}

#[cfg(test)]
mod atomic_write_tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "before").unwrap();

        atomic_write(&target.to_string_lossy(), "after").unwrap();

        assert_eq!(std::fs::read_to_string(target).unwrap(), "after");
    }

    #[test]
    fn unified_diff_headers_avoid_double_slash_for_absolute_paths() {
        let diff = unified_diff("old\n", "new\n", "/tmp/work/a.txt");
        assert!(diff.contains("--- /tmp/work/a.txt"), "got: {diff}");
        assert!(diff.contains("+++ /tmp/work/a.txt"), "got: {diff}");
        assert!(!diff.contains("a//"), "got: {diff}");
        assert!(!diff.contains("b//"), "got: {diff}");
    }

    #[test]
    fn unified_diff_headers_keep_git_prefix_for_relative_paths() {
        let diff = unified_diff("old\n", "new\n", "src/a.rs");
        assert!(diff.contains("--- a/src/a.rs"), "got: {diff}");
        assert!(diff.contains("+++ b/src/a.rs"), "got: {diff}");
    }

    #[test]
    fn is_absolute_path_recognizes_platform_forms() {
        assert!(is_absolute_path("/tmp/x"));
        assert!(is_absolute_path("C:\\work\\x"));
        assert!(is_absolute_path("\\\\server\\share\\x"));
        assert!(!is_absolute_path("src/a.rs"));
        assert!(!is_absolute_path("./a.rs"));
    }

    #[test]
    fn diff_stats_between_counts_changes_and_first_line() {
        let before = "a\nb\nc\nd\ne\n";
        let after = "a\nb\nX\nY\ne\n";

        let (added, removed, first_line) = diff_stats_between(before, after);
        assert_eq!((added, removed, first_line), (2, 2, 3));
    }

    #[test]
    fn diff_stats_between_handles_insert_and_delete() {
        let before = "a\nb\nc\n";
        let after = "a\nb\nB2\nc\nd\n";
        let (added, removed, first_line) = diff_stats_between(before, after);
        assert_eq!((added, removed, first_line), (2, 0, 3));
    }

    #[test]
    fn diff_stats_between_identical_content_is_zero() {
        let (added, removed, first_line) = diff_stats_between("x\ny\n", "x\ny\n");
        assert_eq!((added, removed, first_line), (0, 0, 1));
    }

    #[test]
    fn normalize_unifies_mixed_endings_to_lf() {
        let (lf, endings) = normalize_newlines("a\r\nb\rc\nd");
        assert_eq!(lf, "a\nb\nc\nd");
        assert!(endings.mixed);
        assert_eq!(endings.preferred, Ending::Lf);
    }

    #[test]
    fn normalize_reports_pure_endings() {
        let (lf, endings) = normalize_newlines("a\r\nb\r\n");
        assert_eq!(lf, "a\nb\n");
        assert_eq!(endings.preferred, Ending::Crlf);
        assert!(!endings.mixed);

        let (lf, endings) = normalize_newlines("a\nb\n");
        assert_eq!(lf, "a\nb\n");
        assert_eq!(endings.preferred, Ending::Lf);
        assert!(!endings.mixed);

        let (lf, endings) = normalize_newlines("a\rb\r");
        assert_eq!(lf, "a\nb\n");
        assert_eq!(endings.preferred, Ending::Lf);
        assert!(!endings.mixed);
    }

    #[test]
    fn line_index_matches_read_semantics() {
        let index = LineIndex::new("a\nb\n");
        assert_eq!(index.lines(), &["a", "b"]);
        assert_eq!(index.line_count(), 2);
        assert_eq!(index.line_of_byte(0), 1);
        assert_eq!(index.line_of_byte(2), 2);

        assert_eq!(LineIndex::new("a\n\nb\n").lines(), &["a", "", "b"]);
    }

    #[test]
    fn raw_offset_mapping_inverts_normalization() {
        let raw = "a\r\nb\rc\n";
        let (lf, _) = normalize_newlines(raw);
        assert_eq!(lf, "a\nb\nc\n");
        assert_eq!(raw_offset_for_lf_offset(raw, 0), Some(0));
        assert_eq!(raw_offset_for_lf_offset(raw, 2), Some(3));
        assert_eq!(raw_offset_for_lf_offset(raw, 4), Some(5));
        assert_eq!(raw_offset_for_lf_offset(raw, 6), Some(7));
    }

    #[test]
    fn ending_at_reads_local_line_ending() {
        assert_eq!(ending_at("a\r\nb", 0), Some(Ending::Crlf));
        assert_eq!(ending_at("a\nb", 0), Some(Ending::Lf));
        assert_eq!(ending_at("a\rb", 0), Some(Ending::Lf));
        assert_eq!(ending_at("abc", 0), None);
    }

    #[test]
    fn windows_reserved_names_are_detected() {
        for name in [
            "NUL",
            "nul",
            "NUL.txt",
            "CON",
            "COM1",
            "LPT9",
            "CONIN$",
            "conout$.txt",
            "aux.txt.bak",
        ] {
            assert!(is_windows_reserved_name(name), "{name}");
        }
        for name in [
            "NULL",
            "COM0",
            "LPT0",
            "console",
            "nul_file",
            "auxiliary.txt",
        ] {
            assert!(!is_windows_reserved_name(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn guards_reject_symlink_fifo_and_dev_null() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "x").unwrap();
        let link = dir.path().join("link.txt");
        symlink(&target, &link).unwrap();
        let err = ensure_writable_regular_target(&link.to_string_lossy()).unwrap_err();
        assert_eq!(err.code(), "symlink_target");
        assert!(err.message().contains("target.txt"), "{}", err.message());

        let fifo = dir.path().join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            ensure_writable_regular_target(&fifo.to_string_lossy())
                .unwrap_err()
                .code(),
            "unsupported_file_type"
        );
        assert_eq!(
            ensure_readable_regular_file(&fifo.to_string_lossy())
                .unwrap_err()
                .code(),
            "unsupported_file_type"
        );
        assert_eq!(
            ensure_readable_regular_file("/dev/null")
                .unwrap_err()
                .code(),
            "unsupported_file_type"
        );
        assert!(ensure_writable_regular_target(&target.to_string_lossy()).is_ok());
        assert!(
            ensure_writable_regular_target(&dir.path().join("new.txt").to_string_lossy()).is_ok()
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_preserves_existing_mode_and_defaults_new_file_to_0644() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("run.sh");
        std::fs::write(&script, "#!/bin/sh\necho old\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        atomic_write(&script.to_string_lossy(), "#!/bin/sh\necho new\n").unwrap();
        let existing_mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            existing_mode, 0o755,
            "existing executable script must preserve 0755, got {existing_mode:o}"
        );

        let fresh = dir.path().join("fresh.rs");
        atomic_write(&fresh.to_string_lossy(), "pub fn ok() {}\n").unwrap();
        let fresh_mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            fresh_mode, 0o644,
            "newly created workspace file must not silently drop to 0600, got {fresh_mode:o}"
        );
    }

    #[test]
    fn atomic_write_bare_filename_normalizes_empty_parent_to_dot() {

        assert_eq!(Path::new("foo.txt").parent(), Some(Path::new("")));

        fn normalize(p: &Path) -> &Path {
            p.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
        }
        assert_eq!(normalize(Path::new("foo.txt")), Path::new("."));
        assert_eq!(normalize(Path::new("dir/foo.txt")), Path::new("dir"));
        assert_eq!(normalize(Path::new("/abs/foo.txt")), Path::new("/abs"));
    }
}
