use std::sync::Arc;
use std::time::Duration;

use qaqh_github::types::{IssueFilter, PullFilter};
use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ContentRef2, ResourceScope, ToolArtifact, ToolDomain,
    ToolModeMembership, ToolSpec,
};
use qaqh_tool_core::{OutputBudget, ToolCallContext, ToolName, ToolRisk};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::ci_tools::{READ_NET_CAPS, resolve_repo_slug};
use crate::{GitHubToolDeps, ensure_oauth_interactive, exec_failure, field_failure};

const MAX_BODY_CHARS: usize = 8 * 1024;
const MAX_PATCH_CHARS: usize = 12 * 1024;

fn clip_head(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}\n...[truncated]")
}

fn parse_issue_filter(raw: Option<&str>) -> Result<IssueFilter, qaqh_tool_core::v2::ToolFailure> {
    match raw.map(str::trim).unwrap_or("open") {
        "open" | "" => Ok(IssueFilter::Open),
        "closed" => Ok(IssueFilter::Closed),
        "all" => Ok(IssueFilter::All),
        other => Err(field_failure(
            "state",
            format!("expected open/closed/all, got {other:?}"),
        )),
    }
}

fn parse_pull_filter(raw: Option<&str>) -> Result<PullFilter, qaqh_tool_core::v2::ToolFailure> {
    match raw.map(str::trim).unwrap_or("open") {
        "open" | "" => Ok(PullFilter::Open),
        "closed" => Ok(PullFilter::Closed),
        "all" => Ok(PullFilter::All),
        other => Err(field_failure(
            "state",
            format!("expected open/closed/all, got {other:?}"),
        )),
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct IssuesArgs {
    /// Operation: `list` (default) or `get`.
    #[serde(default)]
    pub action: Option<String>,
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Filter for `list`: `open` (default), `closed`, or `all`.
    #[serde(default)]
    pub state: Option<String>,
    /// Issue number (required for `get`).
    #[serde(default)]
    pub number: Option<u64>,
    /// Maximum items for `list` or comments for `get` (1..=30, default 15).
    #[serde(default)]
    pub limit: Option<u8>,
}

pub(crate) struct GitHubIssuesTool {
    deps: GitHubToolDeps,
}

impl GitHubIssuesTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubIssuesTool {
    type Args = IssuesArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_issues").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "List GitHub repository issues or read a specific issue with its comments. Automatically prompts interactive OAuth login if not signed in.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "issue", "issues", "bug", "task", "triage"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let action = args.action.as_deref().map(str::trim).unwrap_or("list");
            if !matches!(action, "list" | "get" | "") {
                return Err(field_failure("action", "expected `list` or `get`"));
            }
            let _ = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let api = deps
                .client()
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;
            let limit = args.limit.unwrap_or(15).clamp(1, 30);

            if action == "get" {
                let number = args
                    .number
                    .filter(|n| *n > 0)
                    .ok_or_else(|| field_failure("number", "required (> 0) for action=`get`"))?;
                let issue = api
                    .get_issue(&slug, number)
                    .await
                    .map_err(|err| exec_failure(format!("get_issue failed: {err}"), None))?;
                let comments = api
                    .list_issue_comments(&slug, number, limit)
                    .await
                    .map_err(|err| exec_failure(format!("list_issue_comments failed: {err}"), None))?;
                let labels = issue
                    .labels
                    .iter()
                    .map(|l| l.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut out = vec![format!(
                    "#{} [{}] {} (by @{}, labels=[{}])\n{}",
                    issue.number,
                    issue.state.label(),
                    issue.title,
                    issue.author,
                    labels,
                    issue.html_url
                )];
                if !issue.body.trim().is_empty() {
                    out.push(format!("\n## Body\n{}", clip_head(&issue.body, MAX_BODY_CHARS)));
                }
                if !comments.is_empty() {
                    out.push(format!("\n## Comments ({})", comments.len()));
                    for c in comments {
                        out.push(format!(
                            "--- @{} ({}):\n{}",
                            c.author,
                            c.created_at,
                            clip_head(&c.body, 2048)
                        ));
                    }
                }
                return Ok(ToolArtifact::WebDocument {
                    url: issue.html_url,
                    content: ContentRef2::Inline {
                        text: out.join("\n"),
                    },
                });
            }

            let filter = parse_issue_filter(args.state.as_deref())?;
            let issues = api
                .list_issues(&slug, filter, limit)
                .await
                .map_err(|err| exec_failure(format!("list_issues failed: {err}"), None))?;
            let mut out = vec![format!(
                "repo: {} issues ({}, count={})",
                slug.name_with_owner(),
                filter.label(),
                issues.len()
            )];
            for item in issues {
                let labels = if item.labels.is_empty() {
                    String::new()
                } else {
                    format!(
                        " [{}]",
                        item.labels
                            .iter()
                            .map(|l| l.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                out.push(format!(
                    "#{} [{}] {} (by @{}, {} comments){} {}",
                    item.number,
                    item.state.label(),
                    item.title,
                    item.author,
                    item.comments_count,
                    labels,
                    item.html_url
                ));
            }
            Ok(ToolArtifact::WebDocument {
                url: format!("https://github.com/{}/issues", slug.name_with_owner()),
                content: ContentRef2::Inline {
                    text: out.join("\n"),
                },
            })
        })
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct PullsArgs {
    /// Operation: `list` (default), `get`, `files`, or `reviews`.
    #[serde(default)]
    pub action: Option<String>,
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Filter for `list`: `open` (default), `closed`, or `all`.
    #[serde(default)]
    pub state: Option<String>,
    /// Pull request number (required for `get`, `files`, `reviews`).
    #[serde(default)]
    pub number: Option<u64>,
    /// Maximum items for `list`, `files`, or `reviews` (1..=30, default 15).
    #[serde(default)]
    pub limit: Option<u8>,
}

pub(crate) struct GitHubPullsTool {
    deps: GitHubToolDeps,
}

impl GitHubPullsTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubPullsTool {
    type Args = PullsArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_pulls").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "List GitHub pull requests or inspect a PR's details, changed files/diffs, and reviews. Automatically prompts interactive OAuth login if not signed in.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "pr", "pull", "review", "diff", "merge"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let action = args.action.as_deref().map(str::trim).unwrap_or("list");
            if !matches!(action, "list" | "get" | "files" | "reviews" | "") {
                return Err(field_failure(
                    "action",
                    "expected `list`, `get`, `files`, or `reviews`",
                ));
            }
            let _ = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let api = deps
                .client()
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;
            let limit = args.limit.unwrap_or(15).clamp(1, 30);

            if matches!(action, "get" | "files" | "reviews") {
                let number = args
                    .number
                    .filter(|n| *n > 0)
                    .ok_or_else(|| field_failure("number", "required (> 0) for PR lookup"))?;
                match action {
                    "get" => {
                        let pr = api
                            .get_pull(&slug, number)
                            .await
                            .map_err(|err| exec_failure(format!("get_pull failed: {err}"), None))?;
                        let mut out = vec![format!(
                            "#{} [{:?}] {} ({} -> {}, by @{}, +{} -{}, {} files)\n{}",
                            pr.number,
                            pr.state,
                            pr.title,
                            pr.head_ref,
                            pr.base_ref,
                            pr.author,
                            pr.additions,
                            pr.deletions,
                            pr.changed_files,
                            pr.html_url
                        )];
                        if !pr.body.trim().is_empty() {
                            out.push(format!("\n## Body\n{}", clip_head(&pr.body, MAX_BODY_CHARS)));
                        }
                        return Ok(ToolArtifact::WebDocument {
                            url: pr.html_url,
                            content: ContentRef2::Inline {
                                text: out.join("\n"),
                            },
                        });
                    }
                    "files" => {
                        let files = api
                            .list_pull_files(&slug, number, limit)
                            .await
                            .map_err(|err| exec_failure(format!("list_pull_files failed: {err}"), None))?;
                        let mut out = vec![format!(
                            "PR #{number} changed files (count={})",
                            files.len()
                        )];
                        let mut budget = MAX_PATCH_CHARS;
                        for f in files {
                            out.push(format!(
                                "- {} [{}] (+{} -{})",
                                f.filename, f.status, f.additions, f.deletions
                            ));
                            if let Some(patch) = f.patch
                                && budget > 0
                            {
                                let clipped = clip_head(&patch, budget.min(2048));
                                budget = budget.saturating_sub(clipped.chars().count());
                                out.push(clipped);
                            }
                        }
                        return Ok(ToolArtifact::WebDocument {
                            url: format!(
                                "https://github.com/{}/pull/{number}/files",
                                slug.name_with_owner()
                            ),
                            content: ContentRef2::Inline {
                                text: out.join("\n"),
                            },
                        });
                    }
                    "reviews" => {
                        let reviews = api
                            .list_pull_reviews(&slug, number, limit)
                            .await
                            .map_err(|err| exec_failure(format!("list_pull_reviews failed: {err}"), None))?;
                        let mut out = vec![format!("PR #{number} reviews (count={})", reviews.len())];
                        for r in reviews {
                            out.push(format!(
                                "- @{} [{}]{}",
                                r.author,
                                r.state.label(),
                                if r.body.trim().is_empty() {
                                    String::new()
                                } else {
                                    format!(": {}", clip_head(&r.body, 1024))
                                }
                            ));
                        }
                        return Ok(ToolArtifact::WebDocument {
                            url: format!(
                                "https://github.com/{}/pull/{number}",
                                slug.name_with_owner()
                            ),
                            content: ContentRef2::Inline {
                                text: out.join("\n"),
                            },
                        });
                    }
                    _ => unreachable!(),
                }
            }

            let filter = parse_pull_filter(args.state.as_deref())?;
            let pulls = api
                .list_pulls(&slug, filter, limit)
                .await
                .map_err(|err| exec_failure(format!("list_pulls failed: {err}"), None))?;
            let mut out = vec![format!(
                "repo: {} pull requests ({}, count={})",
                slug.name_with_owner(),
                filter.label(),
                pulls.len()
            )];
            for item in pulls {
                out.push(format!(
                    "#{} [{:?}] {} ({} -> {}, by @{}, {} comments) {}",
                    item.number,
                    item.state,
                    item.title,
                    item.head_ref,
                    item.base_ref,
                    item.author,
                    item.comments_count,
                    item.html_url
                ));
            }
            Ok(ToolArtifact::WebDocument {
                url: format!("https://github.com/{}/pulls", slug.name_with_owner()),
                content: ContentRef2::Inline {
                    text: out.join("\n"),
                },
            })
        })
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct ReleasesArgs {
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Optional release tag (e.g. `v27-Canary`). When omitted, lists recent releases.
    #[serde(default)]
    pub tag: Option<String>,
    /// Maximum releases to list when `tag` is omitted (1..=20, default 10).
    #[serde(default)]
    pub limit: Option<u8>,
}

pub(crate) struct GitHubReleasesTool {
    deps: GitHubToolDeps,
}

impl GitHubReleasesTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubReleasesTool {
    type Args = ReleasesArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_releases").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "List GitHub releases or inspect release notes and downloadable assets for a tag.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "release", "tag", "canary", "assets", "changelog"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        true
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let _ = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let api = deps
                .client()
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;
            let limit = args.limit.unwrap_or(10).clamp(1, 20);
            let releases = api
                .list_releases(&slug, limit)
                .await
                .map_err(|err| exec_failure(format!("list_releases failed: {err}"), None))?;

            if let Some(tag) = args.tag.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                let Some(rel) = releases.into_iter().find(|r| r.tag_name == tag) else {
                    return Err(exec_failure(
                        format!("release tag {tag:?} not found in recent {limit} releases"),
                        None,
                    ));
                };
                let mut out = vec![format!(
                    "{} ({}) draft={} prerelease={}\n{}",
                    rel.name.as_deref().unwrap_or(&rel.tag_name),
                    rel.tag_name,
                    rel.is_draft,
                    rel.is_prerelease,
                    rel.html_url
                )];
                if !rel.assets.is_empty() {
                    out.push(format!("\n## Assets ({})", rel.assets.len()));
                    for a in rel.assets {
                        out.push(format!(
                            "- {} ({} bytes, {} downloads) {}",
                            a.name, a.size_bytes, a.download_count, a.browser_download_url
                        ));
                    }
                }
                if !rel.body.trim().is_empty() {
                    out.push(format!("\n## Notes\n{}", clip_head(&rel.body, MAX_BODY_CHARS)));
                }
                return Ok(ToolArtifact::WebDocument {
                    url: rel.html_url,
                    content: ContentRef2::Inline {
                        text: out.join("\n"),
                    },
                });
            }

            let mut out = vec![format!(
                "repo: {} releases (count={})",
                slug.name_with_owner(),
                releases.len()
            )];
            for rel in releases {
                out.push(format!(
                    "- {} ({}) prerelease={} draft={} assets={} {}",
                    rel.tag_name,
                    rel.name.as_deref().unwrap_or(""),
                    rel.is_prerelease,
                    rel.is_draft,
                    rel.assets.len(),
                    rel.html_url
                ));
            }
            Ok(ToolArtifact::WebDocument {
                url: format!("https://github.com/{}/releases", slug.name_with_owner()),
                content: ContentRef2::Inline {
                    text: out.join("\n"),
                },
            })
        })
    }
}
