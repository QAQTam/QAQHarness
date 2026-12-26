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
