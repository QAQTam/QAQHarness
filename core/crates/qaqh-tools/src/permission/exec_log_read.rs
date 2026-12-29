//! In-band read of the current session's authoritative exec log.
//!
//! ADR-0035 tells the model to `read` / `grep` that log after a spill. The
//! file lives under `sessions_dir()`, which ADR-0086 keeps on the self-admin
//! list. This predicate opens only the current session's `exec/` directory and
//! its direct `*.log` children, and only for read-class file tools.

use std::path::{Path, PathBuf};

use qaqh_config_schema::policy::ToolCategory;

use super::permission::{
    extract_raw_target_paths, normalize_lexically, path_within_dir, resolve_target_path,
    resolve_target_path_in, suspicious_path_syntax,
};

pub(crate) fn in_band_exec_log_read(
    session_id: &str,
    tool_name: &str,
    args: &serde_json::Value,
    category: ToolCategory,
    workspace_root: &Path,
) -> bool {
    if category != ToolCategory::Read || !matches!(tool_name, "read" | "grep" | "glob") {
        return false;
    }
    if !qaqh_config_schema::exec_log_path::session_id_is_one_component(session_id) {
        return false;
    }
    let data_dir = qaqh_config_schema::platform::data_dir();
    if !data_dir.is_absolute() {
        return false;
    }
    let raw_paths = extract_raw_target_paths(tool_name, args);
    if raw_paths.is_empty()
        || raw_paths
            .iter()
            .any(|raw| suspicious_path_syntax(raw).is_some())
    {
        return false;
    }
    let exec_dir = resolve_target_path(qaqh_config_schema::exec_log_path::exec_output_log_dir(
        &data_dir, session_id,
    ));
    raw_paths.iter().all(|raw| {
        let resolved = resolve_target_path_in(PathBuf::from(raw), workspace_root);
        is_direct_log(&exec_dir, &resolved) && !path_has_symlink(&resolved)
    })
}

fn is_direct_log(exec_dir: &Path, candidate: &Path) -> bool {
    let exec_dir = normalize_lexically(exec_dir);
    let candidate = normalize_lexically(candidate);
    if !path_within_dir(&candidate, &exec_dir) {
        return false;
    }
    let extra = candidate
        .components()
        .count()
        .saturating_sub(exec_dir.components().count());
    match extra {
        0 => true,
        1 => candidate
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(qaqh_config_schema::exec_log_path::is_log_file_name),
        _ => false,
    }
}

fn path_has_symlink(path: &Path) -> bool {
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        match std::fs::symlink_metadata(current) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
        cursor = current.parent().filter(|parent| *parent != current);
    }
    false
}
