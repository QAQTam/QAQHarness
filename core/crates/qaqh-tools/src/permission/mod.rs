
#![cfg_attr(not(test), forbid(unsafe_code))]
pub mod command_class;
pub mod conflict;
pub mod exec_admission;
pub(crate) mod exec_risk;
pub mod permission;
pub mod trust_roots;
pub mod workspace;

pub use command_class::{
    ExecCommandClass, ExecShellKind, classify_exec_args, classify_exec_command, default_shell_kind,
    exec_argument_tokens, exec_shell_kind,
};
pub use permission::{
    PermissionDecision, PermissionLevel, PermissionRisk, ToolCategory, TrustedFolderSet,
    all_within_workspace, classify_risk, extract_target_paths_in,
    is_exec_self_administration_path, is_self_administration_path, is_skill_instruction_path,
    normalize_lexically, patch_target_paths, path_within_dir, resolve_target_path,
    resolve_target_path_in,
};
pub use trust_roots::{
    approval_trust_root_allowed, contains_self_administration_path,
    contains_skill_instruction_root, protected_descendants_under,
};

pub fn resolve_workspace_path(workspace: &str, path: &str) -> String {
    use std::path::Path;
    if path.is_empty() {
        return path.to_string();
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return crate::permission::permission::normalize_lexically(p)
            .to_string_lossy()
            .to_string();
    }
    if workspace.is_empty() || workspace == "." {
        return path.to_string();
    }
    let joined = Path::new(workspace).join(p);

    crate::permission::permission::normalize_lexically(&joined)
        .to_string_lossy()
        .to_string()
}

pub fn display_path(abs_path: &str, workspace: &str) -> String {

    let normalized: std::path::PathBuf = std::path::Path::new(abs_path).components().collect();
    let norm_str = normalized.to_string_lossy();

    let ws = workspace.trim_end_matches(['/', '\\']);

    if !ws.is_empty() && ws != "." {

        if norm_str.len() >= ws.len()
            && norm_str.as_bytes()[..ws.len()].eq_ignore_ascii_case(ws.as_bytes())
        {
            let (_, tail) = norm_str.split_at(ws.len());
            let rel = tail.trim_start_matches(['/', '\\']);
            return rel.replace('\\', "/");
        }
    }

    norm_str.replace('\\', "/")
}

#[cfg(test)]
mod permission_collab_tests;
#[cfg(test)]
mod permission_w3_w7_tests;
