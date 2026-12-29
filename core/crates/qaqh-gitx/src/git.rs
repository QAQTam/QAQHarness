
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::error::{GitxError, Result};

/// `core.hooksPath` 哨兵：gitx 在宿主侧裸跑 `git`，绝不能执行仓库内 `.git/hooks`
/// （仓库内容可能是恶意注入的）。目录刻意不创建——git 对不存在的
/// `core.hooksPath` 一律静默跳过 hooks（C-02，v27.0.1）。
fn neutral_hooks_path() -> &'static Path {
    static HOOKS: OnceLock<PathBuf> = OnceLock::new();
    HOOKS.get_or_init(|| std::env::temp_dir().join("qaqh-gitx-no-hooks"))
}

fn run_git(dir: &Path, args: &[&OsStr]) -> Result<String> {
    let mut hooks_config = OsString::from("core.hooksPath=");
    hooks_config.push(neutral_hooks_path().as_os_str());
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        // C-02（v27.0.1）：以 `-c` 覆盖仓库级配置，阻断写入型仓库配置在宿主
        // git 调用中落地执行（fsmonitor 守护进程 / hooks 脚本）。
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg(&hooks_config)
        .args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => GitxError::GitUnavailable,
        _ => GitxError::Io(error),
    })?;
    if !output.status.success() {
        let command = args
            .iter()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(GitxError::Git { command, stderr });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn verify_repository(dir: &Path) -> Result<()> {
    match run_git(
        dir,
        &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
    ) {
        Ok(_) => Ok(()),
        Err(GitxError::Git { stderr, .. }) if stderr.contains("not a git repository") => Err(
            GitxError::NotARepository(dir.to_string_lossy().into_owned()),
        ),
        Err(error) => Err(error),
    }
}

pub fn validate_branch(branch: &str) -> Result<()> {
    run_git(
        std::env::temp_dir().as_path(),
        &[
            OsStr::new("check-ref-format"),
            OsStr::new("--branch"),
            OsStr::new(branch),
        ],
    )
    .map(|_| ())
    .map_err(|_| GitxError::InvalidBranch(branch.to_string()))
}

pub fn rev_parse_commit(dir: &Path, rev: &str) -> Result<String> {
    let revision = format!("{rev}^{{commit}}");
    let stdout = run_git(
        dir,
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--verify"),
            OsStr::new(&revision),
        ],
    )?;
    Ok(stdout.trim().to_string())
}

#[must_use]
pub fn current_branch(dir: &Path) -> Option<String> {
    let stdout = run_git(
        dir,
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--abbrev-ref"),
            OsStr::new("HEAD"),
        ],
    )
    .ok()?;
    match stdout.trim() {
        "HEAD" | "" => None,
        branch => Some(branch.to_string()),
    }
}

pub fn is_dirty(dir: &Path) -> Result<bool> {
    let stdout = run_git(dir, &[OsStr::new("status"), OsStr::new("--porcelain")])?;
    Ok(!stdout.trim().is_empty())
}

pub fn worktree_add(source_root: &Path, path: &Path, branch: &str, base: &str) -> Result<()> {
    run_git(
        source_root,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("-b"),
            OsStr::new(branch),
            path.as_os_str(),
            OsStr::new(base),
        ],
    )
    .map(|_| ())
}

pub fn worktree_add_existing(source_root: &Path, path: &Path, branch: &str) -> Result<()> {
    run_git(
        source_root,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            path.as_os_str(),
            OsStr::new(branch),
        ],
    )
    .map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBranch {
    pub name: String,
    pub current: bool,
    pub head_sha: Option<String>,
    pub upstream: Option<String>,
}

pub fn list_local_branches(dir: &Path) -> Result<Vec<LocalBranch>> {
    verify_repository(dir)?;
    let stdout = run_git(
        dir,
        &[
            OsStr::new("for-each-ref"),
            OsStr::new("--format=%(HEAD)%09%(refname:short)%09%(objectname:short)%09%(upstream:short)"),
            OsStr::new("refs/heads"),
        ],
    )?;
    let mut branches = Vec::new();
    for line in stdout.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(4, '\t');
        let head = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let sha = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let upstream = parts
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        branches.push(LocalBranch {
            name: name.to_string(),
            current: head.trim() == "*",
            head_sha: sha,
            upstream,
        });
    }
    branches.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));
    Ok(branches)
}

pub fn checkout_branch(dir: &Path, branch: &str) -> Result<()> {
    validate_branch(branch)?;
    let root = canonical_worktree_root(dir)?;
    let branches = list_local_branches(&root)?;
    let Some(target) = branches.iter().find(|b| b.name == branch) else {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("local branch `{branch}` does not exist"),
        )));
    };
    if target.current {
        return Ok(());
    }
    if is_dirty(&root)? {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "working tree has uncommitted changes; commit or stash before switching branches",
        )));
    }
    for wt in worktree_list(&root)? {
        if wt.branch.as_deref() == Some(branch) {
            let wt_canonical = std::fs::canonicalize(&wt.path).unwrap_or(wt.path);
            if wt_canonical != root {
                return Err(GitxError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "branch `{branch}` is already checked out at {}",
                        wt_canonical.display()
                    ),
                )));
            }
        }
    }
    run_git(
        &root,
        &[OsStr::new("switch"), OsStr::new("--"), OsStr::new(branch)],
    )
    .map(|_| ())
}

pub fn worktree_remove(source_root: &Path, path: &Path, force: bool) -> Result<()> {
    let mut args: Vec<&OsStr> = vec![OsStr::new("worktree"), OsStr::new("remove")];
    if force {
        args.push(OsStr::new("--force"));
    }
    args.push(path.as_os_str());
    run_git(source_root, &args).map(|_| ())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
}

pub fn worktree_list(repo: &Path) -> Result<Vec<RawWorktree>> {
    verify_repository(repo)?;
    let stdout = run_git(
        repo,
        &[
            OsStr::new("worktree"),
            OsStr::new("list"),
            OsStr::new("--porcelain"),
        ],
    )?;
    let mut worktrees = Vec::new();
    let mut current: Option<RawWorktree> = None;
    for line in stdout.lines() {
        if line.is_empty() {
            if let Some(entry) = current.take() {
                worktrees.push(entry);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(RawWorktree {
                path: PathBuf::from(path),
                head: None,
                branch: None,
                detached: false,
            });
        } else if let Some(head) = line.strip_prefix("HEAD ") {
            if let Some(entry) = current.as_mut() {
                entry.head = Some(head.to_string());
            }
        } else if let Some(branch) = line.strip_prefix("branch ") {
            if let Some(entry) = current.as_mut() {
                entry.branch = Some(
                    branch
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch)
                        .to_string(),
                );
            }
        } else if line == "detached"
            && let Some(entry) = current.as_mut()
        {
            entry.detached = true;
        }
    }
    if let Some(entry) = current.take() {
        worktrees.push(entry);
    }
    Ok(worktrees)
}

pub fn status_porcelain_v2(dir: &Path) -> Result<String> {
    run_git(
        dir,
        &[
            OsStr::new("status"),
            OsStr::new("--porcelain=v2"),
            OsStr::new("--branch"),
        ],
    )
}

pub fn unpushed_log(dir: &Path, max_count: u32) -> Result<Vec<(String, String)>> {
    let stdout = run_git(
        dir,
        &[
            OsStr::new("log"),
            OsStr::new(&format!("--max-count={max_count}")),
            OsStr::new("--format=%h%x09%s"),
            OsStr::new("@{u}..HEAD"),
        ],
    )?;
    Ok(stdout
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once('\t') {
            Some((hash, subject)) => (hash.to_string(), subject.to_string()),
            None => (line.to_string(), String::new()),
        })
        .collect())
}

fn invalid_path(path: &str, reason: &str) -> GitxError {
    GitxError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!("unsafe gitx path {path:?}: {reason}"),
    ))
}

fn canonical_worktree_root(dir: &Path) -> Result<PathBuf> {
    let root = std::fs::canonicalize(dir)?;
    let prefix = run_git(
        &root,
        &[OsStr::new("rev-parse"), OsStr::new("--show-prefix")],
    )?;
    let prefix = prefix.strip_suffix('\n').unwrap_or(&prefix);
    let prefix = prefix.strip_suffix('\r').unwrap_or(prefix);
    if !prefix.is_empty() {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "gitx operations require the managed worktree root, not a subdirectory",
        )));
    }
    Ok(root)
}

fn validate_relative_path(dir: &Path, path: &str) -> Result<PathBuf> {
    if path.is_empty() || path.contains('\0') {
        return Err(invalid_path(path, "expected a non-empty relative path"));
    }
    if path.contains('\\') {
        return Err(invalid_path(path, "use '/' as the path separator"));
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(invalid_path(
            path,
            "drive-relative and absolute paths are forbidden",
        ));
    }

    let mut relative = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(invalid_path(path, "parent traversal is forbidden"));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(invalid_path(path, "absolute paths are forbidden"));
            }
        }
    }
    if relative.as_os_str().is_empty() {
        return Err(invalid_path(
            path,
            "expected a path below the worktree root",
        ));
    }

    let root = std::fs::canonicalize(dir)?;
    let mut current = root.clone();
    for component in relative.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(_) => {
                current = std::fs::canonicalize(&current)?;
                if !current.starts_with(&root) {
                    return Err(invalid_path(path, "symlink resolves outside the worktree"));
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidFilename
                ) =>
            {
                break;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(relative)
}

pub fn diff(dir: &Path, path: Option<&str>) -> Result<String> {
    let relative = path
        .map(|path| validate_relative_path(dir, path))
        .transpose()?;
    let root = canonical_worktree_root(dir)?;
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("--literal-pathspecs"),
        OsStr::new("diff"),
        OsStr::new("--no-ext-diff"),
        OsStr::new("--no-textconv"),
        OsStr::new("--no-color"),
        OsStr::new("HEAD"),
        OsStr::new("--"),
    ];
    if let Some(relative) = &relative {
        args.push(relative.as_os_str());
    }
    run_git(&root, &args)
}

pub fn commit(dir: &Path, message: &str) -> Result<String> {
    if message.trim().is_empty() || message.contains('\0') {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "gitx commit message must be non-empty and contain no NUL",
        )));
    }
    let root = canonical_worktree_root(dir)?;
    run_git(
        &root,
        &[
            OsStr::new("--literal-pathspecs"),
            OsStr::new("add"),
            OsStr::new("--all"),
            OsStr::new("--"),
            OsStr::new("."),
        ],
    )?;
    run_git(
        &root,
        &[
            OsStr::new("commit"),
            OsStr::new("-m"),
            OsStr::new(message),
            OsStr::new("--"),
        ],
    )?;
    rev_parse_commit(&root, "HEAD")
}

/// 单行 Git 归属信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameInfo {
    pub commit: String,
    pub short_commit: String,
    pub author: String,
    pub committed_at_ms: u64,
    pub summary: String,
}

fn parse_blame_porcelain(stdout: &str) -> Option<BlameInfo> {
    let mut lines = stdout.lines();
    let header = lines.next()?;
    let commit = header.split_whitespace().next()?.trim();
    if commit.is_empty() || commit.bytes().all(|b| b == b'0') {
        return None;
    }
    let short_commit = commit.get(..7).unwrap_or(commit).to_string();
    let mut author = String::new();
    let mut author_time: Option<u64> = None;
    let mut committer_time: Option<u64> = None;
    let mut summary = String::new();

    for line in lines {
        if line.starts_with('\t') {
            break;
        }
        if let Some(rest) = line.strip_prefix("author ") {
            author = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("author-time ") {
            author_time = rest.trim().parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("committer-time ") {
            committer_time = rest.trim().parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("summary ") {
            summary = rest.to_string();
        }
    }

    let ts_secs = author_time.or(committer_time).unwrap_or(0);
    Some(BlameInfo {
        commit: commit.to_string(),
        short_commit,
        author,
        committed_at_ms: ts_secs.saturating_mul(1000),
        summary,
    })
}

/// 按需查询指定文件单行（1-based）的 Git Blame 归属；未追踪/未提交/越界行返回 `Ok(None)`。
pub fn blame_line(dir: &Path, path: &str, line: u32) -> Result<Option<BlameInfo>> {
    if line == 0 {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "gitx blame line must be >= 1",
        )));
    }
    let relative = validate_relative_path(dir, path)?;
    let root = canonical_worktree_root(dir)?;
    let range = format!("{line},{line}");
    match run_git(
        &root,
        &[
            OsStr::new("--literal-pathspecs"),
            OsStr::new("blame"),
            OsStr::new("--porcelain"),
            OsStr::new("--no-textconv"),
            OsStr::new("-L"),
            OsStr::new(&range),
            OsStr::new("--"),
            relative.as_os_str(),
        ],
    ) {
        Ok(stdout) => Ok(parse_blame_porcelain(&stdout)),
        Err(GitxError::Git { stderr, .. })
            if stderr.contains("no such path")
                || stderr.contains("has only")
                || stderr.contains("is outside repository")
                || stderr.contains("No commit")
                || stderr.contains("does not have any commits") =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod blame_tests {
    use super::*;

    #[test]
    fn parses_committed_and_ignores_uncommitted_blame_porcelain() {
        let committed = "\
0123456789abcdef0123456789abcdef01234567 1 1 1
author QAQTam
author-mail <a@example.com>
author-time 1766480000
author-tz +0800
committer QAQTam
committer-time 1766480005
summary feat: add blame
filename src/lib.rs
\tpub fn demo() {}
";
        let info = parse_blame_porcelain(committed).expect("committed line");
        assert_eq!(info.short_commit, "0123456");
        assert_eq!(info.author, "QAQTam");
        assert_eq!(info.committed_at_ms, 1_766_480_000_000);
        assert_eq!(info.summary, "feat: add blame");

        let uncommitted = "\
0000000000000000000000000000000000000000 1 1 1
author Not Committed Yet
author-time 1766480100
summary uncommitted
\tlet x = 1;
";
        assert!(parse_blame_porcelain(uncommitted).is_none());
    }

    #[test]
    fn blame_line_rejects_invalid_line_and_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(blame_line(dir.path(), "a.rs", 0).is_err());
        assert!(blame_line(dir.path(), "../secret.rs", 1).is_err());
        assert!(blame_line(dir.path(), "/etc/passwd", 1).is_err());
    }
}
