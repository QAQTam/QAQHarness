use serde::{Deserialize, Serialize};

use crate::slug::{RepoSlug, validate_git_sha};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitHubKind {
    Pull,
    Issue,
    ActionRun,
    Commit,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitHubTarget {
    Number(u64),
    ActionRun { run_id: u64, job_id: Option<u64> },
    Commit(String),
    ReleaseTag(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRef {
    pub kind: GitHubKind,
    pub slug: RepoSlug,
    pub target: GitHubTarget,
    pub url: String,
}

pub fn parse_github_url(raw: &str) -> Option<GitHubRef> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("https://www.github.com/"))?;
    let path = rest
        .split_once('#')
        .map_or(rest, |(p, _)| p)
        .split_once('?')
        .map_or(rest, |(p, _)| p)
        .trim_end_matches('/');

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 4 {
        return None;
    }
    let owner = *segments.first()?;
    let repo = *segments.get(1)?;
    let slug = RepoSlug::new(owner, repo).ok()?;
    let section = *segments.get(2)?;

    let (kind, target) = match section {
        "pull" => {
            let number = segments.get(3)?.parse::<u64>().ok().filter(|n| *n > 0)?;
            (GitHubKind::Pull, GitHubTarget::Number(number))
        }
        "issues" => {
            let number = segments.get(3)?.parse::<u64>().ok().filter(|n| *n > 0)?;
            (GitHubKind::Issue, GitHubTarget::Number(number))
        }
        "commit" => {
            let sha = *segments.get(3)?;
            if !validate_git_sha(sha) {
                return None;
            }
            (GitHubKind::Commit, GitHubTarget::Commit(sha.to_owned()))
        }
        "actions" => {
            if *segments.get(3)? != "runs" {
                return None;
            }
            let run_id = segments.get(4)?.parse::<u64>().ok().filter(|n| *n > 0)?;
            let job_id = if segments.get(5).copied() == Some("job") {
                Some(segments.get(6)?.parse::<u64>().ok().filter(|n| *n > 0)?)
            } else {
                None
            };
            (
                GitHubKind::ActionRun,
                GitHubTarget::ActionRun { run_id, job_id },
            )
        }
        "releases" => {
            if *segments.get(3)? != "tag" {
                return None;
            }
            let tag = *segments.get(4)?;
            if tag.is_empty() || tag.len() > 200 || tag.contains("..") {
                return None;
            }
            (GitHubKind::Release, GitHubTarget::ReleaseTag(tag.to_owned()))
        }
        _ => return None,
    };

    Some(GitHubRef {
        kind,
        slug,
        target,
        url: trimmed.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pr_run_job_commit_and_release_urls() {
        let pr = parse_github_url("https://github.com/oven-sh/bun/pull/51849/checks")
            .expect("pr url");
        assert_eq!(pr.kind, GitHubKind::Pull);
        assert_eq!(pr.target, GitHubTarget::Number(51849));

        let job = parse_github_url(
            "https://github.com/QAQTam/QAQHarness/actions/runs/52327581743/job/161838255856?pr=1",
        )
        .expect("job url");
        assert_eq!(
            job.target,
            GitHubTarget::ActionRun {
                run_id: 52327581743,
                job_id: Some(161838255856),
            }
        );

        let rel = parse_github_url("https://github.com/QAQTam/QAQHarness/releases/tag/v27.12.0")
            .expect("release url");
        assert_eq!(rel.target, GitHubTarget::ReleaseTag("v27.12.0".into()));
    }

    #[test]
    fn rejects_non_github_and_invalid_urls() {
        assert!(parse_github_url("http://github.com/a/b/pull/1").is_none());
        assert!(parse_github_url("https://evil.example/a/b/pull/1").is_none());
        assert!(parse_github_url("https://github.com/a/b/pull/0").is_none());
        assert!(parse_github_url("https://github.com/a/../pull/1").is_none());
    }
}
