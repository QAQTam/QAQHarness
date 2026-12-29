
#![cfg_attr(not(test), forbid(unsafe_code))]

pub mod error;
pub mod git;
pub mod grants;
pub mod paths;
pub mod registry;
pub mod remote;
pub mod snapshot;
pub mod status;
pub mod tools;

pub mod v2;

pub mod wire;

pub use error::{GitxError, Result};
pub use git::{LocalBranch, RawWorktree};
pub use registry::WorktreeRecord;
pub use tools::GitxHost;

pub use qaqh_protocol::{GitFileStatus, GitSnapshot};
pub use wire::{
    GITX_SCHEMA, GitStatusSnapshot, GitUnpushedCommit, GitxWorktreeCreateResult,
    GitxWorktreeListResult, GitxWorktreeRemoveResult, GitxWorktreeUnbindResult,
    ManagedWorktreeRecord, WorktreeBindingView, WorktreeCreateParams,
};

use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeBinding {
    pub worktree_root: PathBuf,
    pub source_root: PathBuf,
    pub branch: String,
    pub head_sha: String,
    pub owner_session_id: String,
}

pub struct WorktreeManager {
    source_root: PathBuf,
}

impl WorktreeManager {

    #[must_use]
    pub fn new(source_root: impl Into<PathBuf>) -> Self {
        Self {
            source_root: source_root.into(),
        }
    }

    #[must_use]
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    pub fn list(&self) -> Result<Vec<ManagedWorktreeRecord>> {
        let registry = self.load_registry()?;
        Ok(registry
            .records()
            .iter()
            .map(|record| self.record_to_view(record))
            .collect())
    }

    pub fn list_unmanaged(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .list_worktrees_detailed()?
            .1
            .into_iter()
            .map(|raw| raw.path)
            .collect())
    }

    pub fn list_worktrees_detailed(
        &self,
    ) -> Result<(Vec<ManagedWorktreeRecord>, Vec<git::RawWorktree>)> {
        let registry = self.load_registry()?;
        let canonical =
            |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let source_canonical = canonical(&self.source_root);
        let managed_paths = registry
            .records()
            .iter()
            .map(|record| canonical(&record.path))
            .collect::<Vec<_>>();
        let managed = registry
            .records()
            .iter()
            .map(|record| self.record_to_view(record))
            .collect();
        let unmanaged = git::worktree_list(&self.source_root)?
            .into_iter()
            .filter(|raw| {
                let path = canonical(&raw.path);
                path != source_canonical && !managed_paths.contains(&path)
            })
            .collect();
        Ok((managed, unmanaged))
    }

    pub fn list_branches(&self) -> Result<Vec<git::LocalBranch>> {
        git::list_local_branches(&self.source_root)
    }

    pub fn checkout_branch(&self, branch: &str) -> Result<()> {
        git::checkout_branch(&self.source_root, branch)
    }

    pub fn create(
        &self,
        params: &WorktreeCreateParams,
        owner_session_id: Option<&str>,
    ) -> Result<ManagedWorktreeRecord> {
        self.create_for_branch(
            &params.branch_name,
            params.base_ref.as_deref(),
            true,
            owner_session_id,
        )
    }

    pub fn create_for_branch(
        &self,
        branch_name: &str,
        base_ref: Option<&str>,
        create_branch: bool,
        owner_session_id: Option<&str>,
    ) -> Result<ManagedWorktreeRecord> {
        git::verify_repository(&self.source_root)?;
        git::validate_branch(branch_name)?;
        let head_sha = if create_branch {
            let base = base_ref.unwrap_or("HEAD");
            git::rev_parse_commit(&self.source_root, base)?
        } else {
            let branches = git::list_local_branches(&self.source_root)?;
            if !branches.iter().any(|b| b.name == branch_name) {
                return Err(GitxError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("local branch `{branch_name}` does not exist"),
                )));
            }
            for wt in git::worktree_list(&self.source_root)? {
                if wt.branch.as_deref() == Some(branch_name) {
                    return Err(GitxError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!(
                            "branch `{branch_name}` is already checked out at {}",
                            wt.path.display()
                        ),
                    )));
                }
            }
            let target_ref = format!("refs/heads/{branch_name}");
            git::rev_parse_commit(&self.source_root, &target_ref)?
        };

        let base_dir = paths::worktree_base_dir(&self.source_root);
        std::fs::create_dir_all(&base_dir)?;
        ensure_gitignored(&base_dir)?;

        let dir_name = format!(
            "{}-{}",
            paths::slugify_branch(branch_name),
            paths::new_collision_suffix()
        );
        let path = base_dir.join(dir_name);
        if create_branch {
            let base = base_ref.unwrap_or("HEAD");
            git::worktree_add(&self.source_root, &path, branch_name, base)?;
        } else {
            git::worktree_add_existing(&self.source_root, &path, branch_name)?;
        }

        let record = WorktreeRecord {
            id: uuid::Uuid::now_v7().to_string(),
            branch: branch_name.to_string(),
            slug: paths::slugify_branch(branch_name),
            path: path.clone(),
            head_sha,
            owner_session_id: owner_session_id.map(str::to_string),
            created_at_ms: registry::now_epoch_ms(),
        };
        let mut registry = self.load_registry()?;
        if let Err(error) = registry.insert(record.clone()) {
            let _ = git::worktree_remove(&self.source_root, &path, true);
            let _ = std::fs::remove_dir(&path);
            return Err(error);
        }
        Ok(self.record_to_view(&record))
    }

    pub fn bind(&self, worktree_id: &str, session_id: &str) -> Result<WorktreeBinding> {
        let mut registry = self.load_registry()?;
        let record = registry.bind_owner(worktree_id, session_id)?;
        Ok(WorktreeBinding {
            worktree_root: record.path,
            source_root: self.source_root.clone(),
            branch: record.branch,
            head_sha: record.head_sha,
            owner_session_id: session_id.to_string(),
        })
    }

    pub fn unbind(&self, worktree_id: &str, session_id: &str) -> Result<()> {
        let mut registry = self.load_registry()?;
        registry.unbind_owner(worktree_id, session_id)
    }

    pub fn remove(&self, worktree_id: &str, force: bool, session_id: Option<&str>) -> Result<()> {
        let registry = self.load_registry()?;
        let record = registry
            .find(worktree_id)
            .cloned()
            .ok_or_else(|| GitxError::NotManaged(worktree_id.to_string()))?;
        if let (Some(requestor), Some(owner)) = (session_id, record.owner_session_id.as_deref())
            && requestor != owner
        {
            return Err(GitxError::NotOwner(
                worktree_id.to_string(),
                requestor.to_string(),
            ));
        }
        if !force && record.path.is_dir() && git::is_dirty(&record.path)? {
            return Err(GitxError::DirtyWorktree(worktree_id.to_string()));
        }
        git::worktree_remove(&self.source_root, &record.path, force)?;
        let mut registry = self.load_registry()?;
        registry.remove(worktree_id)?;
        Ok(())
    }

    pub fn snapshot(&self) -> Result<GitSnapshot> {
        snapshot::build(&self.source_root)
    }

    pub fn status(&self) -> Result<GitStatusSnapshot> {
        status::build(&self.source_root)
    }

    pub fn diff(&self, path: Option<&str>) -> Result<String> {
        git::diff(&self.source_root, path)
    }

    pub fn commit(&self, message: &str) -> Result<String> {
        git::commit(&self.source_root, message)
    }

    pub fn stage(&self, paths: &[String]) -> Result<u32> {
        git::stage(&self.source_root, paths)
    }

    pub fn unstage(&self, paths: &[String]) -> Result<u32> {
        git::unstage(&self.source_root, paths)
    }

    pub fn commit_staged(&self, message: &str) -> Result<String> {
        git::commit_staged(&self.source_root, message)
    }

    pub fn remotes(&self) -> Result<Vec<qaqh_protocol::GitRemoteView>> {
        remote::list_remotes(&self.source_root)
    }

    pub fn blame_line(&self, path: &str, line: u32) -> Result<Option<git::BlameInfo>> {
        git::blame_line(&self.source_root, path, line)
    }

    pub fn record_for_session(&self, session_id: &str) -> Result<Option<WorktreeRecord>> {
        let registry = self.load_registry()?;
        // C-02（v27.0.1）：registry.json 位于 `.qaqh`（工作区文件工具审批面之外），
        // `record.path` 可能被恶意改写；必须规范化后仍落在 worktree base 子树内，
        // 否则按无记录处理（消费方回退 workspace root，属降权方向）。
        let base = paths::worktree_base_dir(&self.source_root);
        Ok(registry
            .records()
            .iter()
            .find(|record| record.owner_session_id.as_deref() == Some(session_id))
            .filter(|record| record_path_within_base(&record.path, &base))
            .cloned())
    }

    fn load_registry(&self) -> Result<registry::Registry> {
        registry::Registry::load(&paths::worktree_base_dir(&self.source_root))
    }

    fn record_to_view(&self, record: &WorktreeRecord) -> ManagedWorktreeRecord {
        ManagedWorktreeRecord {
            schema: GITX_SCHEMA.to_string(),
            id: record.id.clone(),
            branch: record.branch.clone(),
            slug: record.slug.clone(),
            path: record.path.to_string_lossy().into_owned(),
            source_root: self.source_root.to_string_lossy().into_owned(),
            head_sha: record.head_sha.clone(),
            owner_session_id: record.owner_session_id.clone(),
            created_at_ms: record.created_at_ms,
            missing_dir: !record.path.is_dir(),
        }
    }
}

/// `candidate` 规范化（优先 canonicalize 以穿透符号链接）后是否严格位于
/// `base` 子树内。越界即拒绝（Fail-Closed）。
fn record_path_within_base(candidate: &Path, base: &Path) -> bool {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| normalize_lexically(path));
    let base = canonical(base);
    let candidate = canonical(candidate);
    candidate != base && candidate.starts_with(&base)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            component => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn ensure_gitignored(base_dir: &Path) -> Result<()> {
    let qaqh_dir = base_dir
        .parent()
        .ok_or_else(|| GitxError::Io(std::io::Error::other("worktree base dir has no parent")))?;
    let ignore_path = qaqh_dir.join(".gitignore");
    let existing = std::fs::read_to_string(&ignore_path).unwrap_or_default();
    if existing
        .lines()
        .any(|line| line.trim() == paths::WORKTREE_IGNORE_ENTRY)
    {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ignore_path)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(file)?;
    }
    writeln!(file, "{}", paths::WORKTREE_IGNORE_ENTRY)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn init_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        std::fs::write(root.join(".gitignore"), ".qaqh/\n").unwrap();
        for args in [
            ["init", "-b", "main"],
            ["config", "user.name", "qaqh-test"],
            ["config", "user.email", "qaqh-test@example.com"],
        ] {
            let status = Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }
        std::fs::write(root.join("README.md"), "hello\n").unwrap();
        let status = Command::new("git")
            .current_dir(root)
            .args(["add", "."])
            .status()
            .unwrap();
        assert!(status.success());
        let status = Command::new("git")
            .current_dir(root)
            .args(["commit", "-m", "init"])
            .status()
            .unwrap();
        assert!(status.success());
        dir
    }

    #[test]
    fn create_bind_conflict_remove_round_trip() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        let params = WorktreeCreateParams {
            branch_name: "feature/auth".to_string(),
            base_ref: None,
            attach: false,
        };
        let view = manager.create(&params, None).unwrap();
        assert!(view.path.contains("feature-auth-"));
        assert!(!view.missing_dir);

        let ignore = std::fs::read_to_string(repo.path().join(".qaqh").join(".gitignore")).unwrap();
        assert!(ignore.lines().any(|line| line.trim() == "worktree/"));

        assert_eq!(
            git::current_branch(Path::new(&view.path)).as_deref(),
            Some("feature/auth")
        );

        let binding = manager.bind(&view.id, "ses-1").unwrap();
        assert_eq!(binding.branch, "feature/auth");
        assert_eq!(binding.source_root, repo.path());
        assert!(matches!(
            manager.bind(&view.id, "ses-2"),
            Err(GitxError::OwnerConflict(_, _))
        ));
        assert!(manager.bind(&view.id, "ses-1").is_ok());

        std::fs::write(binding.worktree_root.join("dirty.txt"), "wip\n").unwrap();
        assert!(matches!(
            manager.remove(&view.id, false, Some("ses-1")),
            Err(GitxError::DirtyWorktree(_))
        ));

        manager.remove(&view.id, true, Some("ses-1")).unwrap();
        assert!(!binding.worktree_root.exists());
        assert!(manager.list().unwrap().is_empty());
    }

    #[test]
    fn snapshot_reports_branch_dirty_and_unmanaged() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        let snap = manager.snapshot().unwrap();
        assert_eq!(snap.branch.as_deref(), Some("main"));
        assert!(!snap.dirty);
        assert!(!snap.detached);

        let params = WorktreeCreateParams {
            branch_name: "side".to_string(),
            base_ref: None,
            attach: false,
        };
        let view = manager.create(&params, Some("ses-9")).unwrap();
        let unmanaged = manager.list_unmanaged().unwrap();
        assert!(unmanaged.is_empty());
        let listed = manager.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].owner_session_id.as_deref(), Some("ses-9"));

        let manual = paths::worktree_base_dir(repo.path()).join("manual-wt");
        let status = Command::new("git")
            .current_dir(repo.path())
            .args(["worktree", "add", "-b", "manual-branch"])
            .arg(&manual)
            .status()
            .unwrap();
        assert!(status.success());
        let unmanaged = manager.list_unmanaged().unwrap();
        assert_eq!(unmanaged.len(), 1);
        assert_eq!(
            std::fs::canonicalize(&unmanaged[0]).unwrap(),
            std::fs::canonicalize(&manual).unwrap()
        );

        std::fs::write(Path::new(&view.path).join("untracked.txt"), "x\n").unwrap();
        assert!(git::is_dirty(Path::new(&view.path)).unwrap());
        let snap = manager.snapshot().unwrap();
        assert!(!snap.dirty);
    }

    #[test]
    fn diff_and_commit_round_trip_on_managed_worktree() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        let view = manager
            .create(
                &WorktreeCreateParams {
                    branch_name: "feature/diff-commit".to_string(),
                    base_ref: None,
                    attach: false,
                },
                None,
            )
            .unwrap();
        let worktree = PathBuf::from(&view.path);
        let scoped = WorktreeManager::new(&worktree);
        std::fs::write(worktree.join("README.md"), "updated\n").unwrap();

        let diff = scoped.diff(Some("README.md")).unwrap();
        assert!(diff.contains("-hello"));
        assert!(diff.contains("+updated"));
        assert_eq!(scoped.diff(None).unwrap(), diff);

        assert!(scoped.diff(Some(":(glob)**")).unwrap().is_empty());

        let message = "feat: \"quoted\"; $(touch injected) `touch backtick`";
        let commit = scoped.commit(message).unwrap();
        assert_eq!(commit, git::rev_parse_commit(&worktree, "HEAD").unwrap());
        assert!(scoped.diff(None).unwrap().is_empty());
        assert!(!git::is_dirty(&worktree).unwrap());
        assert!(!worktree.join("injected").exists());
        assert!(!worktree.join("backtick").exists());
        let output = Command::new("git")
            .current_dir(&worktree)
            .args(["log", "-1", "--format=%B"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), message);
    }

    #[test]
    fn diff_rejects_absolute_traversal_and_ambiguous_paths() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        let absolute = repo.path().join("README.md").to_string_lossy().into_owned();
        for path in [
            absolute,
            "../README.md".to_string(),
            "nested/../../README.md".to_string(),
            "..\\outside.txt".to_string(),
            "C:\\outside.txt".to_string(),
            "C:outside.txt".to_string(),
            "\\\\server\\share\\outside.txt".to_string(),
            "/etc/passwd".to_string(),
            String::new(),
            ".".to_string(),
        ] {
            assert!(
                matches!(
                    manager.diff(Some(&path)),
                    Err(GitxError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
                ),
                "unsafe path was accepted: {path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn diff_rejects_symlink_escape_in_existing_and_missing_descendants() {
        use std::os::unix::fs::symlink;

        let repo = init_repo();
        let outside = TempDir::new().unwrap();
        std::fs::create_dir(outside.path().join("nested")).unwrap();
        std::fs::write(outside.path().join("nested").join("secret.txt"), "secret\n").unwrap();
        symlink(outside.path(), repo.path().join("escape")).unwrap();
        symlink(
            outside.path().join("nested").join("secret.txt"),
            repo.path().join("secret-link"),
        )
        .unwrap();
        let manager = WorktreeManager::new(repo.path());

        for path in [
            "escape/nested/secret.txt",
            "escape/missing.txt",
            "secret-link",
        ] {
            assert!(
                matches!(
                    manager.diff(Some(path)),
                    Err(GitxError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
                ),
                "symlink escape was accepted: {path}"
            );
        }
    }

    #[test]
    fn diff_and_commit_reject_repository_subdirectory_as_worktree_root() {
        let repo = init_repo();
        std::fs::create_dir(repo.path().join("nested")).unwrap();
        std::fs::write(repo.path().join("README.md"), "updated\n").unwrap();
        let staged = Command::new("git")
            .current_dir(repo.path())
            .args(["add", "README.md"])
            .status()
            .unwrap();
        assert!(staged.success());
        let before = git::rev_parse_commit(repo.path(), "HEAD").unwrap();
        let manager = WorktreeManager::new(repo.path().join("nested"));

        for result in [manager.diff(None), manager.commit("must not commit")] {
            assert!(matches!(
                result,
                Err(GitxError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
            ));
        }
        let cached = Command::new("git")
            .current_dir(repo.path())
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap();
        assert!(cached.status.success());
        assert_eq!(String::from_utf8_lossy(&cached.stdout).trim(), "README.md");
        assert_eq!(before, git::rev_parse_commit(repo.path(), "HEAD").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn whitespace_named_subdirectory_is_not_mistaken_for_the_repository_root() {
        let repo = init_repo();
        let nested = repo.path().join(" ");
        std::fs::create_dir(&nested).unwrap();
        let manager = WorktreeManager::new(&nested);

        for result in [manager.diff(None), manager.commit("must not commit")] {
            assert!(matches!(
                result,
                Err(GitxError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
            ));
        }
    }

    #[test]
    fn commit_rejects_invalid_message_before_staging() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        std::fs::write(repo.path().join("README.md"), "updated\n").unwrap();
        let before = git::rev_parse_commit(repo.path(), "HEAD").unwrap();

        for message in ["", " \t", "bad\0message"] {
            assert!(
                matches!(
                    manager.commit(message),
                    Err(GitxError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
                ),
                "invalid commit message was accepted: {message:?}"
            );
        }
        let staged = Command::new("git")
            .current_dir(repo.path())
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap();
        assert!(staged.status.success());
        assert!(staged.stdout.is_empty());
        assert_eq!(before, git::rev_parse_commit(repo.path(), "HEAD").unwrap());
    }

    #[test]
    fn invalid_branch_is_rejected_before_any_side_effect() {
        let repo = init_repo();
        let manager = WorktreeManager::new(repo.path());
        let params = WorktreeCreateParams {
            branch_name: "bad branch..name".to_string(),
            base_ref: None,
            attach: false,
        };
        assert!(matches!(
            manager.create(&params, None),
            Err(GitxError::InvalidBranch(_))
        ));

        assert!(!paths::worktree_base_dir(repo.path()).exists());
    }

    #[test]
    fn record_for_session_rejects_registry_paths_outside_worktree_base() {
        // C-02（v27.0.1）：`registry.json` 位于 `.qaqh`（工作区文件工具的审批面之外），
        // 内容可能被恶意改写；`record.path` 必须规范化后仍落在
        // `<source_root>/.qaqh/worktree/` 子树内，否则按无记录处理。
        let repo = TempDir::new().unwrap();
        let base = paths::worktree_base_dir(repo.path());
        std::fs::create_dir_all(&base).unwrap();

        let outside = TempDir::new().unwrap();
        let record = registry::WorktreeRecord {
            id: "wt-evil".to_string(),
            branch: "feature/evil".to_string(),
            slug: "evil".to_string(),
            path: outside.path().to_path_buf(),
            head_sha: "0".repeat(40),
            owner_session_id: Some("ses-1".to_string()),
            created_at_ms: 0,
        };
        std::fs::write(
            registry::registry_path(&base),
            serde_json::to_string(&vec![record]).unwrap(),
        )
        .unwrap();

        let manager = WorktreeManager::new(repo.path());
        assert!(
            manager.record_for_session("ses-1").unwrap().is_none(),
            "registry record.path outside .qaqh/worktree must be rejected"
        );

        // 正常记录（位于 base 子树内）不受影响。
        let inside = base.join("feature-x-1");
        std::fs::create_dir_all(&inside).unwrap();
        let record = registry::WorktreeRecord {
            id: "wt-ok".to_string(),
            branch: "feature/x".to_string(),
            slug: "feature-x-1".to_string(),
            path: inside,
            head_sha: "1".repeat(40),
            owner_session_id: Some("ses-2".to_string()),
            created_at_ms: 0,
        };
        std::fs::write(
            registry::registry_path(&base),
            serde_json::to_string(&vec![record]).unwrap(),
        )
        .unwrap();
        let found = manager.record_for_session("ses-2").unwrap();
        assert_eq!(found.map(|record| record.id).as_deref(), Some("wt-ok"));
    }

    #[test]
    fn list_and_checkout_local_branches_and_existing_worktree() {
        let repo = init_repo();
        let root = repo.path();
        let status = Command::new("git")
            .current_dir(root)
            .args(["branch", "feature/existing"])
            .status()
            .unwrap();
        assert!(status.success());

        let manager = WorktreeManager::new(root);
        let branches = manager.list_branches().unwrap();
        assert_eq!(branches.len(), 2);
        assert!(branches[0].current && branches[0].name == "main");
        assert!(branches.iter().any(|b| !b.current && b.name == "feature/existing"));

        // 脏树必须拒绝切换分支
        std::fs::write(root.join("README.md"), "dirty\n").unwrap();
        assert!(manager.checkout_branch("feature/existing").is_err());
        std::fs::write(root.join("README.md"), "hello\n").unwrap();

        manager.checkout_branch("feature/existing").unwrap();
        assert_eq!(git::current_branch(root).as_deref(), Some("feature/existing"));
        manager.checkout_branch("main").unwrap();

        // 已存在于 .git 的本地分支可以直接作为 worktree 检出
        let wt = manager
            .create_for_branch("feature/existing", None, false, Some("ses-wt"))
            .unwrap();
        assert_eq!(wt.branch, "feature/existing");
        assert_eq!(
            git::current_branch(Path::new(&wt.path)).as_deref(),
            Some("feature/existing")
        );

        // 已在其他 worktree 检出的分支禁止在主树再次 checkout
        assert!(manager.checkout_branch("feature/existing").is_err());
        // 同分支也不允许再次创建第二个 worktree
        assert!(manager.create_for_branch("feature/existing", None, false, None).is_err());
        // 不存在的分支禁止按已有分支创建 worktree
        assert!(manager.create_for_branch("no/such-branch", None, false, None).is_err());

        // 托管与非托管同时返回且互不混杂
        let manual = paths::worktree_base_dir(root).join("manual-unmanaged");
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(["worktree", "add", "-b", "manual-b"])
                .arg(&manual)
                .status()
                .unwrap()
                .success()
        );
        let (managed, unmanaged) = manager.list_worktrees_detailed().unwrap();
        assert_eq!(managed.len(), 1);
        assert_eq!(unmanaged.len(), 1);
        assert_eq!(unmanaged[0].branch.as_deref(), Some("manual-b"));
    }
}
