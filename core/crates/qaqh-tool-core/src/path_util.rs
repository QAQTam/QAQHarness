use std::path::{Path, PathBuf};

pub fn normalize_lexically(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    path_clean::clean(path)
}

pub fn resolve_workspace_path(workspace: &str, path: &str) -> String {
    if path.is_empty() {
        return path.to_string();
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return normalize_lexically(p).to_string_lossy().to_string();
    }
    if workspace.is_empty() || workspace == "." {
        return path.to_string();
    }
    normalize_lexically(&Path::new(workspace).join(p))
        .to_string_lossy()
        .to_string()
}

pub fn resolve_mutation_path(ctx: &crate::tool_api::ToolCallContext, raw_path: &str) -> String {
    resolve_workspace_path(&ctx.workspace_root.to_string_lossy(), raw_path)
}

pub trait FileHashLookup: Send + Sync {
    fn last_hash(&self, path: &str) -> Option<String>;
}

pub struct NoopFileHashLookup;

impl FileHashLookup for NoopFileHashLookup {
    fn last_hash(&self, _path: &str) -> Option<String> {
        None
    }
}

fn path_comparison_key(path: &Path) -> Vec<u8> {
    let raw = path.as_os_str().as_encoded_bytes();
    let stripped = match raw.strip_prefix(br"\\?\") {
        Some(rest) if rest.len() >= 2 && rest[0].is_ascii_alphabetic() && rest[1] == b':' => rest,
        _ => raw,
    };
    let mut bytes = stripped.to_vec();
    if cfg!(windows) {
        for b in &mut bytes {
            if *b == b'/' {
                *b = b'\\';
            } else {
                *b = b.to_ascii_lowercase();
            }
        }
    }
    bytes
}

fn trimmed_key(path: &Path) -> Option<Vec<u8>> {
    let mut key = path_comparison_key(path);
    while key.len() > 1 && matches!(key.last(), Some(b'/' | b'\\')) {
        key.pop();
    }
    if key.is_empty() || key == b"/" || key == b"\\" {
        return None;
    }
    Some(key)
}

pub fn path_within_dir(path: &Path, dir: &Path) -> bool {
    let Some(dir_key) = trimmed_key(dir) else {
        return false;
    };
    let Some(key) = trimmed_key(path) else {
        return false;
    };
    if key == dir_key {
        return true;
    }
    key.strip_prefix(dir_key.as_slice())
        .is_some_and(|rest| rest.first().is_some_and(|b| matches!(b, b'/' | b'\\')))
}
