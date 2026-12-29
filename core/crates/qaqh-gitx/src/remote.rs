//! 远端解析、脱敏与 Fetch / Pull / Push 执行（零全局 `~/.gitconfig` 污染）。

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use qaqh_protocol::{GitRemoteTransport, GitRemoteView};

use crate::error::{GitxError, Result};
use crate::git::{canonical_worktree_root, current_branch, rev_parse_commit, run_git, run_git_network, sanitize_git_text};

pub const DEFAULT_NETWORK_TIMEOUT: Duration = Duration::from_secs(60);

fn validate_arg_token(value: &str, label: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("invalid git {label}: {value:?}"),
        )));
    }
    Ok(trimmed.to_owned())
}

/// 剥离 URL userinfo（如 `https://token@host/...`）并提取 `host`、`owner/repo` 与传输类型。
pub fn parse_remote_url(raw: &str) -> (String, Option<String>, Option<String>, GitRemoteTransport) {
    let trimmed = raw.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        let (authority, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx + 1..]),
            None => (rest, ""),
        };
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority);
        let host = host_port
            .split(':')
            .next()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty());
        let transport = match scheme_lower.as_str() {
            "https" | "http" => GitRemoteTransport::Https,
            "ssh" => GitRemoteTransport::Ssh,
            _ => GitRemoteTransport::Other,
        };
        let sanitized = match host.as_deref() {
            Some(_) if authority.contains('@') && matches!(transport, GitRemoteTransport::Https) => {
                if path_part.is_empty() {
                    format!("{scheme_lower}://{host_port}")
                } else {
                    format!("{scheme_lower}://{host_port}/{path_part}")
                }
            }
            _ => trimmed.to_owned(),
        };
        let slug = extract_repo_slug(path_part);
        return (sanitized, host, slug, transport);
    }

    // SCP-like SSH: `git@github.com:owner/repo.git`
    if let Some((user_host, path_part)) = trimmed.split_once(':')
        && !user_host.contains('\\')
        && !user_host.contains('/')
        && let Some((_, host_raw)) = user_host.split_once('@')
    {
        let host = host_raw.trim().to_ascii_lowercase();
        if !host.is_empty() {
            return (
                trimmed.to_owned(),
                Some(host),
                extract_repo_slug(path_part),
                GitRemoteTransport::Ssh,
            );
        }
    }

    (trimmed.to_owned(), None, None, GitRemoteTransport::Other)
}

fn extract_repo_slug(path_part: &str) -> Option<String> {
    let trimmed = path_part.trim().trim_start_matches('/').trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let mut parts = without_git.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

pub fn list_remotes(dir: &Path) -> Result<Vec<GitRemoteView>> {
    let root = canonical_worktree_root(dir)?;
    let stdout = run_git(&root, &[OsStr::new("remote"), OsStr::new("-v")])?;
    let mut by_name: std::collections::BTreeMap<String, (Option<String>, Option<String>)> =
        std::collections::BTreeMap::new();
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else {
            continue;
        };
        let Some(url) = fields.next() else {
            continue;
        };
        let kind = fields.next().unwrap_or("");
        let entry = by_name.entry(name.to_owned()).or_insert((None, None));
        if kind.contains("fetch") {
            entry.0 = Some(url.to_owned());
        } else if kind.contains("push") {
            entry.1 = Some(url.to_owned());
        }
    }
    let mut out = Vec::with_capacity(by_name.len());
    for (name, (fetch_opt, push_opt)) in by_name {
        let raw_fetch = fetch_opt.or_else(|| push_opt.clone()).unwrap_or_default();
        let raw_push = push_opt.unwrap_or_else(|| raw_fetch.clone());
        let (fetch_url, host, repo_slug, transport) = parse_remote_url(&raw_fetch);
        let (push_url, _, _, _) = parse_remote_url(&raw_push);
        out.push(GitRemoteView {
            name,
            fetch_url,
            push_url,
            host,
            repo_slug,
            transport,
        });
    }
    Ok(out)
}

pub fn resolve_remote(dir: &Path, requested: Option<&str>) -> Result<GitRemoteView> {
    let remotes = list_remotes(dir)?;
    if remotes.is_empty() {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "repository has no configured remotes",
        )));
    }
    let target_name = if let Some(name) = requested {
        validate_arg_token(name, "remote name")?
    } else if let Some(branch) = current_branch(dir)
        && let Ok(val) = run_git(
            dir,
            &[
                OsStr::new("config"),
                OsStr::new("--get"),
                OsStr::new(&format!("branch.{branch}.remote")),
            ],
        )
        && !val.trim().is_empty()
    {
        val.trim().to_owned()
    } else if remotes.iter().any(|r| r.name == "origin") {
        "origin".to_owned()
    } else if remotes.len() == 1 {
        remotes[0].name.clone()
    } else {
        return Err(GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "multiple remotes configured and no tracking remote or `origin` found; specify remote explicitly",
        )));
    };

    remotes
        .into_iter()
        .find(|r| r.name == target_name)
        .ok_or_else(|| {
            GitxError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("remote `{target_name}` does not exist"),
            ))
        })
}

fn count_updated_refs(stderr_and_stdout: &str) -> u32 {
    stderr_and_stdout
        .lines()
        .filter(|line| {
            let t = line.trim();
            t.contains("->")
                && (t.starts_with('*')
                    || t.starts_with('+')
                    || t.starts_with('-')
                    || t.starts_with('!')
                    || t.contains(".."))
        })
        .count() as u32
}

pub fn fetch(
    dir: &Path,
    remote: &str,
    prune: bool,
    credential_helper: Option<(&str, &Path)>,
    timeout: Duration,
) -> Result<u32> {
    let remote = validate_arg_token(remote, "remote name")?;
    let root = canonical_worktree_root(dir)?;
    let mut args: Vec<&OsStr> = vec![OsStr::new("fetch"), OsStr::new("--no-tags")];
    if prune {
        args.push(OsStr::new("--prune"));
    }
    args.push(OsStr::new("--"));
    args.push(OsStr::new(&remote));
    let output = run_git_network(&root, &args, timeout, credential_helper)?;
    Ok(count_updated_refs(&output))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullOutcome {
    pub remote: String,
    pub branch: String,
    pub head_sha: String,
    pub fast_forwarded: bool,
}

pub fn pull(
    dir: &Path,
    remote: &str,
    branch: Option<&str>,
    rebase: bool,
    credential_helper: Option<(&str, &Path)>,
    timeout: Duration,
) -> Result<PullOutcome> {
    let remote = validate_arg_token(remote, "remote name")?;
    let root = canonical_worktree_root(dir)?;
    let cur_branch = current_branch(&root).ok_or_else(|| {
        GitxError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot pull while HEAD is detached",
        ))
    })?;
    let target_branch = match branch {
        Some(b) => validate_arg_token(b, "branch name")?,
        None => cur_branch.clone(),
    };
    let before = rev_parse_commit(&root, "HEAD").ok();
    let mode_flag = if rebase { "--rebase" } else { "--ff-only" };
    let args: Vec<&OsStr> = vec![
        OsStr::new("pull"),
        OsStr::new(mode_flag),
        OsStr::new("--"),
        OsStr::new(&remote),
        OsStr::new(&target_branch),
    ];
    let output = run_git_network(&root, &args, timeout, credential_helper)?;
    let after = rev_parse_commit(&root, "HEAD")?;
    let fast_forwarded = !rebase
        && (before.as_deref() != Some(after.as_str()) || output.contains("Fast-forward"));
    Ok(PullOutcome {
        remote,
        branch: target_branch,
        head_sha: after,
        fast_forwarded,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushOutcome {
    pub remote: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub summary: String,
}

pub fn push(
    dir: &Path,
    remote: &str,
    branch: Option<&str>,
    set_upstream: bool,
    force_with_lease: bool,
    credential_helper: Option<(&str, &Path)>,
    timeout: Duration,
) -> Result<PushOutcome> {
    let remote = validate_arg_token(remote, "remote name")?;
    let root = canonical_worktree_root(dir)?;
    let target_branch = match branch {
        Some(b) => validate_arg_token(b, "branch name")?,
        None => current_branch(&root).ok_or_else(|| {
            GitxError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cannot push while HEAD is detached",
            ))
        })?,
    };
    let mut args: Vec<&OsStr> = vec![OsStr::new("push"), OsStr::new("--porcelain")];
    if set_upstream {
        args.push(OsStr::new("--set-upstream"));
    }
    if force_with_lease {
        args.push(OsStr::new("--force-with-lease"));
    }
    args.push(OsStr::new("--"));
    args.push(OsStr::new(&remote));
    args.push(OsStr::new(&target_branch));
    let output = run_git_network(&root, &args, timeout, credential_helper)?;
    let upstream = if set_upstream {
        Some(format!("{remote}/{target_branch}"))
    } else {
        run_git(
            &root,
            &[
                OsStr::new("rev-parse"),
                OsStr::new("--abbrev-ref"),
                OsStr::new("--symbolic-full-name"),
                OsStr::new(&format!("{target_branch}@{{u}}")),
            ],
        )
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    };
    let summary = sanitize_git_text(output.trim());
    Ok(PushOutcome {
        remote,
        branch: target_branch,
        upstream,
        summary,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn parse_remote_url_strips_userinfo_and_classifies_transport() {
        let (url, host, slug, transport) =
            parse_remote_url("https://x-access-token:gho_secret123@github.com/Owner/Repo.git");
        assert_eq!(url, "https://github.com/Owner/Repo.git");
        assert!(!url.contains("gho_secret123"));
        assert_eq!(host.as_deref(), Some("github.com"));
        assert_eq!(slug.as_deref(), Some("Owner/Repo"));
        assert_eq!(transport, GitRemoteTransport::Https);

        let (ssh_url, ssh_host, ssh_slug, ssh_transport) =
            parse_remote_url("git@gitee.com:team/project.git");
        assert_eq!(ssh_url, "git@gitee.com:team/project.git");
        assert_eq!(ssh_host.as_deref(), Some("gitee.com"));
        assert_eq!(ssh_slug.as_deref(), Some("team/project"));
        assert_eq!(ssh_transport, GitRemoteTransport::Ssh);
    }

    #[test]
    fn local_bare_fetch_push_pull_round_trip() {
        let bare = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "--bare", "-b", "main"])
                .arg(bare.path())
                .status()
                .unwrap()
                .success()
        );
        let work = tempfile::tempdir().unwrap();
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.name", "Test"],
            vec!["config", "user.email", "t@example.com"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(work.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        assert!(
            std::process::Command::new("git")
                .current_dir(work.path())
                .args(["remote", "add", "origin"])
                .arg(bare.path())
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(work.path().join("a.txt"), "1\n").unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(work.path())
                .args(["add", "a.txt"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            std::process::Command::new("git")
                .current_dir(work.path())
                .args(["commit", "-m", "init"])
                .status()
                .unwrap()
                .success()
        );

        let remotes = list_remotes(work.path()).unwrap();
        assert_eq!(remotes.len(), 1);
        assert_eq!(remotes[0].name, "origin");
        assert_eq!(remotes[0].transport, GitRemoteTransport::Other);

        let pushed = push(
            work.path(),
            "origin",
            Some("main"),
            true,
            false,
            None,
            DEFAULT_NETWORK_TIMEOUT,
        )
        .unwrap();
        assert_eq!(pushed.upstream.as_deref(), Some("origin/main"));

        let _ = fetch(work.path(), "origin", true, None, DEFAULT_NETWORK_TIMEOUT).unwrap();
        let pulled = pull(
            work.path(),
            "origin",
            Some("main"),
            false,
            None,
            DEFAULT_NETWORK_TIMEOUT,
        )
        .unwrap();
        assert_eq!(pulled.branch, "main");
    }
}
