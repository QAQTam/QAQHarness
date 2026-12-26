//! B7 / P0-9：审批通过后进入 `trusted_dirs` / `writable_roots` / 持久化信任库之前的过滤与规划。
//!
//! 纯函数：不读写文件系统、不持久化、不依赖 `SessionLoop`，便于单测固定“哪些路径可以被信任”。
//! 受保护路径与 skill 指令根目录的判定统一委托 `qaqh_tools::permission::trust_roots`，
//! 避免在 engine 侧复制 B4 清单。

use std::path::{Path, PathBuf};

use qaqh_protocol::PermissionGrantScope;
use qaqh_tools::permission::trust_roots::approval_trust_root_allowed;

/// 一次审批可以进入信任集合的目录规划。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ApprovalTrustPlan {
    /// 可加入 `trusted_dirs` / `writable_roots`（本次会话/进程内）的目录。
    pub(crate) session_dirs: Vec<PathBuf>,
    /// `session_dirs` 中在 `Persistent` 作用域下允许写入持久化信任库的子集。
    pub(crate) persistent_dirs: Vec<PathBuf>,
    /// `trust_folder` / `Persistent` 时为当前工作目录申请的信任（仅通过过滤时存在）。
    pub(crate) cwd_dir: Option<PathBuf>,
}

fn push_unique(list: &mut Vec<PathBuf>, dir: PathBuf) {
    if !list.contains(&dir) {
        list.push(dir);
    }
}

/// 审批视图 `details.paths` 中可进入信任集合的目录候选：工作区外、且通过
/// [`approval_trust_root_allowed`] 过滤；目录取其本身，文件取父目录。
pub(crate) fn trusted_dir_candidates(paths: &[String], workspace_root: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for raw in paths {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let resolved =
            qaqh_tools::workspace::resolve_target_path_in(PathBuf::from(raw), workspace_root);
        if resolved.as_os_str().is_empty()
            || qaqh_tools::workspace::path_within_dir(&resolved, workspace_root)
        {
            continue;
        }
        let candidate = if resolved.is_dir() {
            resolved
        } else {
            match resolved.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => continue,
            }
        };
        if !approval_trust_root_allowed(&candidate, workspace_root) {
            continue;
        }
        push_unique(&mut candidates, candidate);
    }
    candidates
}

/// 由审批视图的 `details.paths` 计算“可信任目录”。
///
/// 规则（与旧语义对齐，但先过滤）：
/// - 仅当 `effective_scope` 是 `Session` / `Persistent` 时才处理 `details.paths`；
/// - workspace 内路径保持旧行为：不加入 trust（工作区本身可写）；
/// - workspace 外路径：目录取其本身，文件取其父目录作为候选（旧语义）；
/// - 候选目录必须先通过 [`approval_trust_root_allowed`]：自身不是自管理/skill 路径，
///   且**不包含**任何受保护自管理路径或 skill 指令根目录（不把含受保护子路径的父目录纳入信任）；
/// - `Persistent` 才把通过的候选放入 `persistent_dirs`；
/// - `trust_folder` 或 `Persistent` 时的 cwd 信任也走同一过滤（过滤不过就不信任 cwd）。
pub(crate) fn plan_approval_trust(
    category: &str,
    paths: &[String],
    workspace_root: &Path,
    cwd: &Path,
    effective_scope: PermissionGrantScope,
    trust_folder: bool,
) -> ApprovalTrustPlan {
    let mut plan = ApprovalTrustPlan::default();
    // ADR-0088: a read-only approval must never widen `writable_roots` for `exec`.
    if category.eq_ignore_ascii_case("read") {
        return plan;
    }
    if matches!(
        effective_scope,
        PermissionGrantScope::Session | PermissionGrantScope::Persistent
    ) {
        for candidate in trusted_dir_candidates(paths, workspace_root) {
            push_unique(&mut plan.session_dirs, candidate.clone());
            if effective_scope == PermissionGrantScope::Persistent {
                push_unique(&mut plan.persistent_dirs, candidate);
            }
        }
    }
    if trust_folder || effective_scope == PermissionGrantScope::Persistent {
        let resolved_cwd = qaqh_tools::workspace::resolve_target_path(cwd.to_path_buf());
        if approval_trust_root_allowed(&resolved_cwd, workspace_root) {
            plan.cwd_dir = Some(resolved_cwd);
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn temp_workspace() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let ws = temp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        (temp, ws)
    }

    #[test]
    fn once_scope_never_plans_trust() {
        let (temp, ws) = temp_workspace();
        let target = temp.path().join("outside").join("notes.md");
        let plan = plan_approval_trust(
            "write",
            &[target.to_string_lossy().into_owned()],
            &resolve(&ws),
            &ws,
            PermissionGrantScope::Once,
            false,
        );
        assert_eq!(plan, ApprovalTrustPlan::default());
    }

    #[test]
    fn ordinary_external_file_plans_parent_for_session_and_persistent() {
        let (temp, ws) = temp_workspace();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.join("notes.md");
        let paths = vec![target.to_string_lossy().into_owned()];
        let expected = resolve(&outside);
        let session = plan_approval_trust(
            "write",
            &paths,
            &resolve(&ws),
            &ws,
            PermissionGrantScope::Session,
            false,
        );
        assert_eq!(session.session_dirs, vec![expected.clone()]);
        assert!(session.persistent_dirs.is_empty());
        let persistent = plan_approval_trust(
            "write",
            &paths,
            &resolve(&ws),
            &ws,
            PermissionGrantScope::Persistent,
            false,
        );
        assert_eq!(persistent.persistent_dirs, vec![expected.clone()]);
        assert_eq!(persistent.cwd_dir, None, "cwd contains skill roots and is not trusted");
    }

    #[test]
    fn inside_workspace_paths_are_not_added_to_trust() {
        let (_temp, ws) = temp_workspace();
        let inside = ws.join("src").join("main.rs");
        let plan = plan_approval_trust(
            "write",
            &[inside.to_string_lossy().into_owned()],
            &resolve(&ws),
            &ws,
            PermissionGrantScope::Session,
            false,
        );
        assert!(plan.session_dirs.is_empty());
        assert!(plan.persistent_dirs.is_empty());
    }

    #[test]
    fn trusted_dir_candidates_take_parents_dedupe_and_skip_workspace_paths() {
        let (temp, ws) = temp_workspace();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let paths = vec![
            outside.join("a.md").to_string_lossy().into_owned(),
            outside.join("b.md").to_string_lossy().into_owned(),
            ws.join("inside.md").to_string_lossy().into_owned(),
            "   ".to_string(),
        ];
        assert_eq!(
            trusted_dir_candidates(&paths, &resolve(&ws)),
            vec![resolve(&outside)]
        );
        assert!(trusted_dir_candidates(&["   ".to_string()], &resolve(&ws)).is_empty());
    }

    #[test]
    fn trust_root_filter_rejects_protected_descendants_and_ancestors() {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.path().join("data-root");
        std::fs::create_dir_all(data_root.join("workspace").join("sessions")).unwrap();
        let _guard = qaqh_config_schema::platform::push_data_root(&data_root).unwrap();
        let (_ws_temp, ws) = temp_workspace();
        let ws = resolve(&ws);
        let data_root = resolve(&data_root);

        assert!(!approval_trust_root_allowed(&data_root, &ws));
        assert!(!approval_trust_root_allowed(
            &data_root.join("workspace").join("sessions"),
            &ws
        ));
        assert!(!approval_trust_root_allowed(
            &data_root.join("qaqh.db"),
            &ws
        ));
        assert!(!approval_trust_root_allowed(temp.path(), &ws));
        assert!(!approval_trust_root_allowed(&ws, &ws), "workspace root contains project skill roots");
        assert!(approval_trust_root_allowed(&temp.path().join("unrelated"), &ws));

        let home = qaqh_config_schema::platform::home_dir();
        assert!(!approval_trust_root_allowed(
            &home.join(".claude").join("skills").join("x").join("SKILL.md"),
            &ws
        ));
        assert!(!approval_trust_root_allowed(&home.join(".claude"), &ws));
        assert!(!approval_trust_root_allowed(&home, &ws));
    }

    #[test]
    fn protected_details_paths_are_filtered_per_path() {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.path().join("data-root");
        std::fs::create_dir_all(data_root.join("workspace").join("sessions").join("S1")).unwrap();
        let _guard = qaqh_config_schema::platform::push_data_root(&data_root).unwrap();
        let (_ws_temp, ws) = temp_workspace();
        let ws = resolve(&ws);
        let data_root = resolve(&data_root);
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let ordinary = outside.join("ok.txt");
        let paths = vec![
            data_root.join("qaqh.db").to_string_lossy().into_owned(),
            data_root.join("secrets.toml").to_string_lossy().into_owned(),
            data_root
                .join("workspace")
                .join("sessions")
                .join("S1")
                .join("messages.jsonl")
                .to_string_lossy()
                .into_owned(),
            data_root.join("new-file.txt").to_string_lossy().into_owned(),
            ordinary.to_string_lossy().into_owned(),
        ];
        let plan = plan_approval_trust(
            "write",
            &paths,
            &ws,
            &ws,
            PermissionGrantScope::Persistent,
            false,
        );
        assert_eq!(plan.session_dirs, vec![resolve(&outside)]);
        assert_eq!(plan.persistent_dirs, vec![resolve(&outside)]);
        assert_eq!(plan.cwd_dir, None);
    }

    #[test]
    fn read_approval_never_grants_writable_roots() {
        let (temp, ws) = temp_workspace();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let target = outside.join("readme.md");
        let plan = plan_approval_trust(
            "read",
            &[target.to_string_lossy().into_owned()],
            &resolve(&ws),
            &ws,
            PermissionGrantScope::Persistent,
            true,
        );
        assert_eq!(plan, ApprovalTrustPlan::default());
    }

    fn resolve(path: &Path) -> PathBuf {
        qaqh_tools::workspace::resolve_target_path(path.to_path_buf())
    }
}
