//! B4 / B7：审批信任根（`trusted_dirs` / `writable_roots` / 持久化信任库）过滤。
//!
//! 自管理受保护路径清单从 `permission.rs` 的 `is_self_administration_path` 原样迁入本模块，
//! 由该函数与信任根过滤共用同一来源，避免两处清单漂移。
//!
//! 过滤同时拒绝两类候选：
//! 1. 候选本身落在受保护自管理路径 / skill 指令根目录内（或其内部文件）；
//! 2. 候选是受保护路径或 skill 指令根目录的祖先目录（例如直接信任 `data_dir`、home、
//!    workspace 根目录，就会把它们下面的 `qaqh.db`、`secrets.toml`、`.claude/skills` 一并带进信任集合）。

use std::path::{Path, PathBuf};

use super::permission::{
    is_skill_instruction_path, normalize_lexically, path_within_dir, resolve_target_path,
};

/// 自管理受保护路径清单（配置 / 凭据 / 数据库 / 信任文件 / 会话数据）。
pub(crate) fn self_administration_paths() -> Vec<PathBuf> {
    let data_dir = qaqh_config_schema::platform::data_dir();
    [
        qaqh_config_schema::platform::config_path(),
        qaqh_config_schema::platform::providers_path(),
        data_dir.join("secrets.toml"),
        data_dir.join("daemon.endpoint"),
        data_dir.join("daemon.sock"),
        qaqh_config_schema::platform::daemon_lock_path(),
        data_dir.join("qaqh.db"),
        data_dir.join("qaqh.db-wal"),
        data_dir.join("qaqh.db-shm"),
        data_dir
            .join("security")
            .join("workspace-hook-trust-v1.json"),
        qaqh_config_schema::platform::sessions_dir(),
        data_dir.join("workspace").join("sessions"),
        data_dir.join("hooks"),
        data_dir.join("siwc"),
        data_dir.join("deepseek-account.json"),
    ]
    .into_iter()
    .collect()
}

fn normalized(path: &Path) -> PathBuf {
    normalize_lexically(&resolve_target_path(path.to_path_buf()))
}

/// `is_self_administration_path` 的原实现（清单迁入本模块后供其委托）。
pub(crate) fn is_self_administration_path_impl(path: &Path) -> bool {
    let data_dir = qaqh_config_schema::platform::data_dir();
    if !data_dir.is_absolute() {
        return false;
    }
    let candidate = normalized(path);
    self_administration_paths()
        .into_iter()
        .map(|protected| normalized(&protected))
        .any(|protected| path_within_dir(&candidate, &protected))
}

/// `candidate` 本身是否覆盖（等于或包含）任一自管理受保护路径。
pub fn contains_self_administration_path(candidate: &Path) -> bool {
    let data_dir = qaqh_config_schema::platform::data_dir();
    if !data_dir.is_absolute() {
        return false;
    }
    let candidate = normalized(candidate);
    if candidate.as_os_str().is_empty() {
        return false;
    }
    self_administration_paths()
        .into_iter()
        .map(|protected| normalized(&protected))
        .any(|protected| path_within_dir(&protected, &candidate))
}

/// 工作区控制面目录：`.git`（hooks / fsmonitor 可在宿主侧劫持 gitx 的裸 `git`
/// 调用）与 `.qaqh`（worktree registry、项目 hooks 等自管理数据）。写入它们等效
/// 改写 harness / git 的执行面，审批强度与 `data_dir` 自管理路径同级（C-02，v27.0.1）。
pub fn workspace_protected_paths(workspace_root: &Path) -> Vec<PathBuf> {
    let root = normalized(workspace_root);
    if root.as_os_str().is_empty() {
        return Vec::new();
    }
    vec![root.join(".git"), root.join(".qaqh")]
}

/// `path` 是否落在 `workspace_root` 的 `.git` / `.qaqh` 控制面内。
pub fn is_workspace_protected_path(path: &Path, workspace_root: &Path) -> bool {
    let candidate = normalized(path);
    !candidate.as_os_str().is_empty()
        && workspace_protected_paths(workspace_root)
            .iter()
            .any(|protected| path_within_dir(&candidate, protected))
}

/// `candidate` 本身是否覆盖（等于或包含）任一工作区控制面目录。
pub fn contains_workspace_protected_path(candidate: &Path, workspace_root: &Path) -> bool {
    let candidate = normalized(candidate);
    !candidate.as_os_str().is_empty()
        && workspace_protected_paths(workspace_root)
            .iter()
            .any(|protected| path_within_dir(protected, &candidate))
}

/// `candidate` 本身是否覆盖（等于或包含）任一 skill 指令根目录。
pub fn contains_skill_instruction_root(candidate: &Path, workspace_root: &Path) -> bool {
    let candidate = normalized(candidate);
    if candidate.as_os_str().is_empty() {
        return false;
    }
    qaqh_skills::skill_roots(workspace_root)
        .into_iter()
        .any(|root| path_within_dir(&normalized(&root), &candidate))
}

/// 敏感家目录点目录与系统凭据目录：永不进入 `trusted_dirs` / `writable_roots`
/// 或持久化信任库（修复 ADR-0088 实测中 `~/.config`、`~/.cache` 等在提权后被写入
/// `exec` 可写根的回归）。
fn sensitive_home_dirs() -> Vec<PathBuf> {
    let home = qaqh_config_schema::platform::home_dir();
    if !home.is_absolute() {
        return Vec::new();
    }
    [
        ".ssh",
        ".aws",
        ".gnupg",
        ".config",
        ".cache",
        ".local",
        ".kube",
        ".docker",
        "Library/Keychains",
    ]
    .into_iter()
    .map(|rel| home.join(rel))
    .collect()
}

fn is_sensitive_home_path(candidate: &Path) -> bool {
    let home = qaqh_config_schema::platform::home_dir();
    if !home.is_absolute() {
        return false;
    }
    let home_norm = normalized(&home);
    if candidate == home_norm {
        return true;
    }
    sensitive_home_dirs()
        .into_iter()
        .map(|p| normalized(&p))
        .any(|protected| path_within_dir(candidate, &protected))
}

/// 收集落在 `mount_dir` 之内的受保护子路径（仅返回自身存在或直接父目录存在、
/// 可在 `bwrap` 中安全挂载只读覆盖的条目；跳过已被更浅受保护祖先覆盖的子项）。
pub fn protected_descendants_under(mount_dir: &Path, workspace_root: &Path) -> Vec<PathBuf> {
    let mount = normalized(mount_dir);
    if mount.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut candidates = workspace_protected_paths(workspace_root);
    let data_dir = qaqh_config_schema::platform::data_dir();
    if data_dir.is_absolute() {
        candidates.push(data_dir);
    }
    candidates.extend(self_administration_paths());
    candidates.extend(qaqh_skills::skill_roots(workspace_root));
    candidates.extend(sensitive_home_dirs());

    let mut normalized_candidates: Vec<PathBuf> = candidates
        .into_iter()
        .map(|raw| normalized(&raw))
        .filter(|protected| {
            !protected.as_os_str().is_empty()
                && *protected != mount
                && path_within_dir(protected, &mount)
        })
        .collect();
    normalized_candidates.sort_by_key(|p| (p.components().count(), p.clone()));
    normalized_candidates.dedup();

    let mut out: Vec<PathBuf> = Vec::new();
    for protected in normalized_candidates {
        if out.iter().any(|existing| path_within_dir(&protected, existing)) {
            continue;
        }
        let mountable = std::fs::symlink_metadata(&protected).is_ok()
            || protected
                .parent()
                .is_some_and(|parent| std::fs::symlink_metadata(parent).is_ok());
        if mountable {
            out.push(protected);
        }
    }
    out
}

/// B7 / A-5：候选目录（或文件）是否允许进入 `trusted_dirs` / `writable_roots` 或持久化。
///
/// 失败即拒绝：空路径、文件系统根目录、受保护路径或 skill 路径自身、
/// 家目录敏感点目录（`~/.config`/`~/.cache`/`~/.ssh`/`~/.aws`/`~/.gnupg`/Keychains 等）、
/// 以及包含任一受保护路径 / skill 指令根目录的祖先目录都返回 `false`。
pub fn approval_trust_root_allowed(candidate: &Path, workspace_root: &Path) -> bool {
    let candidate = normalized(candidate);
    if candidate.as_os_str().is_empty() || candidate.parent().is_none() {
        return false;
    }
    if is_self_administration_path_impl(&candidate)
        || is_skill_instruction_path(&candidate, workspace_root)
        || is_sensitive_home_path(&candidate)
    {
        return false;
    }
    if contains_self_administration_path(&candidate)
        || contains_skill_instruction_root(&candidate, workspace_root)
        || contains_workspace_protected_path(&candidate, workspace_root)
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_admin_list_protects_sessions_hooks_and_oauth_tokens() {
        let data_dir = qaqh_config_schema::platform::data_dir();
        if !data_dir.is_absolute() {
            return;
        }
        for protected in [
            qaqh_config_schema::platform::sessions_dir().join("s1"),
            data_dir.join("hooks").join("pre.sh"),
            data_dir.join("siwc").join("chatgpt-auth.json"),
            data_dir.join("deepseek-account.json"),
            data_dir
                .join("security")
                .join("workspace-hook-trust-v1.json"),
        ] {
            assert!(
                is_self_administration_path_impl(&protected),
                "expected protected path to be blocked: {}",
                protected.display()
            );
        }
    }

    #[test]
    fn sensitive_home_dotfiles_never_become_trust_roots() {
        let home = qaqh_config_schema::platform::home_dir();
        if !home.is_absolute() {
            return;
        }
        let ws = std::env::temp_dir().join("qaqh-trust-root-ws");
        for blocked in [
            home.clone(),
            home.join(".config"),
            home.join(".cache").join("t4_probe"),
            home.join(".ssh"),
            home.join(".aws"),
            home.join(".gnupg"),
            home.join(".local"),
            home.join("Library").join("Keychains"),
        ] {
            assert!(
                !approval_trust_root_allowed(&blocked, &ws),
                "sensitive home path must never enter trusted_dirs/writable_roots: {}",
                blocked.display()
            );
        }
    }
}
