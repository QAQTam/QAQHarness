use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_OWNER_LEN: usize = 39;
const MAX_REPO_LEN: usize = 100;
const MAX_BRANCH_LEN: usize = 250;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SlugError {
    #[error("invalid GitHub repository slug {raw:?}: expected owner/repo")]
    InvalidFormat { raw: String },
    #[error("invalid GitHub owner segment {owner:?}")]
    InvalidOwner { owner: String },
    #[error("invalid GitHub repo segment {repo:?}")]
    InvalidRepo { repo: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RepoSlug {
    owner: String,
    repo: String,
}

impl RepoSlug {
    pub fn new(owner: impl Into<String>, repo: impl Into<String>) -> Result<Self, SlugError> {
        let owner = owner.into();
        let repo = repo.into();
        if !is_valid_owner(&owner) {
            return Err(SlugError::InvalidOwner { owner });
        }
        if !is_valid_repo(&repo) {
            return Err(SlugError::InvalidRepo { repo });
        }
        Ok(Self { owner, repo })
    }

    pub fn parse(raw: &str) -> Result<Self, SlugError> {
        let trimmed = raw.trim().trim_matches('/');
        let Some((owner, rest)) = trimmed.split_once('/') else {
            return Err(SlugError::InvalidFormat {
                raw: raw.to_owned(),
            });
        };
        if rest.contains('/') {
            return Err(SlugError::InvalidFormat {
                raw: raw.to_owned(),
            });
        }
        let repo = rest.strip_suffix(".git").unwrap_or(rest);
        Self::new(owner, repo)
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn name_with_owner(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// Parses HTTPS or SSH GitHub remote URLs (`https://github.com/o/r.git`, `git@github.com:o/r.git`, `ssh://git@github.com/o/r`).
    pub fn from_remote_url(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("https://github.com/")
            .or_else(|| trimmed.strip_prefix("https://www.github.com/"))
            .or_else(|| trimmed.strip_prefix("http://github.com/"))
            .or_else(|| trimmed.strip_prefix("git@github.com:"))
            .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))?;
        Self::parse(rest).ok()
    }
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.repo)
    }
}

pub fn is_valid_owner(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_OWNER_LEN
        && !raw.starts_with('-')
        && !raw.ends_with('-')
        && !raw.contains("--")
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn is_valid_repo(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_REPO_LEN
        && raw != "."
        && raw != ".."
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn validate_git_branch(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_BRANCH_LEN
        && !raw.starts_with('-')
        && !raw.contains("..")
        && !raw.contains([' ', '\t', '\\', '?', '*', '['])
        && raw.chars().all(|ch| !ch.is_control())
}

pub fn validate_git_sha(raw: &str) -> bool {
    (7..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_full_commit_sha(raw: &str) -> bool {
    matches!(raw.len(), 40 | 64) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_repo_slugs_and_strips_git_suffix() {
        let slug = RepoSlug::parse("QAQTam/QAQHarness.git").expect("valid slug");
        assert_eq!(slug.owner(), "QAQTam");
        assert_eq!(slug.repo(), "QAQHarness");
        assert_eq!(slug.name_with_owner(), "QAQTam/QAQHarness");
    }

    #[test]
    fn rejects_path_traversal_and_malformed_slugs() {
        assert!(RepoSlug::parse("../evil").is_err());
        assert!(RepoSlug::parse("owner/..").is_err());
        assert!(RepoSlug::parse("a/b/c").is_err());
        assert!(RepoSlug::parse("-bad/repo").is_err());
        assert!(RepoSlug::parse("owner/bad repo").is_err());
    }

    #[test]
    fn validates_branch_and_sha_strictly() {
        assert!(validate_git_branch("feat/github-live"));
        assert!(!validate_git_branch("--upload-pack=evil"));
        assert!(!validate_git_branch("a..b"));
        assert!(validate_git_sha("79678f39"));
        assert!(!validate_git_sha("79678f"));
        assert!(!validate_git_sha("zzzzzzz"));
        let sha40 = "ece26e1f8912b4d5569f34855b2eb1ed58e8e520";
        assert!(validate_full_commit_sha(sha40));
        assert!(validate_full_commit_sha(&"a".repeat(64)));
        assert!(!validate_full_commit_sha("ece26e1f"));
        assert!(!validate_full_commit_sha(&"z".repeat(40)));
    }

    #[test]
    fn parses_https_and_ssh_github_remote_urls() {
        for url in [
            "https://github.com/QAQTam/QAQHarness.git",
            "https://github.com/QAQTam/QAQHarness",
            "git@github.com:QAQTam/QAQHarness.git",
            "ssh://git@github.com/QAQTam/QAQHarness.git",
        ] {
            let slug = RepoSlug::from_remote_url(url).expect("github remote");
            assert_eq!(slug.name_with_owner(), "QAQTam/QAQHarness");
        }
        assert!(RepoSlug::from_remote_url("https://gitlab.com/QAQTam/QAQHarness.git").is_none());
        assert!(RepoSlug::from_remote_url("git@bitbucket.org:a/b.git").is_none());
    }
}
