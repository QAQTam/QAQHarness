
use std::path::Path;

pub fn canonical_cwd(path: &Path) -> String {
    #[cfg(windows)]
    {
        match std::fs::canonicalize(path) {
            Ok(path) => {

                let value = qaqh_config_schema::platform::strip_verbatim(&path);
                value.to_string_lossy().replace('/', "\\")
            }
            Err(_) => path.to_string_lossy().replace('/', "\\"),
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::canonicalize(path)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned())
    }
}

pub fn repair_legacy_backslash_cwd(cwd: &str) -> String {
    #[cfg(windows)]
    {
        cwd.to_string()
    }
    #[cfg(not(windows))]
    {
        cwd.replace('\\', "/")
    }
}

pub(crate) fn normalize_path(path: &str) -> String {
    let mut normalized = path.replace('/', "\\");
    while normalized.ends_with('\\') {
        normalized.pop();
    }
    if cfg!(windows) {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

pub(crate) fn cwd_belongs(cwd: &str, workspace_path: &str) -> bool {
    let cwd = normalize_path(cwd);
    let workspace_path = normalize_path(workspace_path);
    !cwd.is_empty()
        && !workspace_path.is_empty()
        && (cwd == workspace_path || cwd.starts_with(&format!("{workspace_path}\\")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn cwd_belongs_matches_self_and_children() {
        assert!(cwd_belongs(r"C:\proj\a", r"C:\proj\a"));
        assert!(cwd_belongs(r"C:\proj\a\src", r"C:\proj\a"));
        assert!(cwd_belongs(r"c:\PROJ\a\src", r"C:\proj\a"));
        assert!(!cwd_belongs(r"C:\proj\ab", r"C:\proj\a"));
    }

    #[test]
    #[cfg(not(windows))]
    fn repair_legacy_cwd_preserves_native_paths_and_repairs_backslashes() {
        assert_eq!(
            repair_legacy_backslash_cwd("/already/fine"),
            "/already/fine"
        );
        assert_eq!(
            repair_legacy_backslash_cwd(r"\home\user\project"),
            "/home/user/project"
        );
    }
}
