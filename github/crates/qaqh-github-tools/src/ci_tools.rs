use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use qaqh_github::live::TailConfig;
use qaqh_github::types::{LiveEvent, RepoSlug, strip_ansi_csi};
use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, ToolCapabilities};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ContentRef2, ResourceScope, ToolArtifact, ToolDomain,
    ToolModeMembership, ToolSpec,
};
use qaqh_tool_core::{OutputBudget, ToolCallContext, ToolName, ToolRisk};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{GitHubToolDeps, ensure_oauth_interactive, exec_failure, field_failure};

const MAX_LOG_CHARS: usize = 16 * 1024;
const DEFAULT_LOG_LINES: usize = 120;
const MAX_LOG_LINES: usize = 400;

pub(crate) const READ_NET_CAPS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Parallel,
    streaming: false,
    cancel_grace: Duration::from_secs(2),
    idempotent: true,
    workspace_bound: false,
    interactive: true,
    image_output: false,
};

const WRITE_NET_CAPS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(2),
    idempotent: false,
    workspace_bound: false,
    interactive: false,
    image_output: false,
};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct CiStatusArgs {
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Git branch name for PR lookup. Defaults to current workspace branch.
    #[serde(default)]
    pub branch: Option<String>,
    /// Commit SHA to filter workflow runs. Defaults to current HEAD when repo is omitted.
    #[serde(default)]
    pub head_sha: Option<String>,
    /// Maximum workflow runs to include (1..=15, default 6).
    #[serde(default)]
    pub limit: Option<u8>,
}

pub(crate) struct GitHubCiStatusTool {
    deps: GitHubToolDeps,
}

impl GitHubCiStatusTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubCiStatusTool {
    type Args = CiStatusArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_ci_status").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "Inspect GitHub PR, workflow runs, and job statuses for the current workspace or an explicit owner/repo. Automatically prompts interactive OAuth login if not signed in.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "ci", "actions", "workflow", "pr", "checks", "status"]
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
            let (snap, _, _) = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let branch = match args.branch {
                Some(b) => Some(b),
                None if args.repo.is_none() => git_stdout(&ctx.workspace_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .filter(|b| b != "HEAD"),
                None => None,
            };
            let head_sha = match args.head_sha {
                Some(sha) => Some(sha),
                None if args.repo.is_none() => git_stdout(&ctx.workspace_root, &["rev-parse", "HEAD"]),
                None => None,
            };
            let limit = args.limit.unwrap_or(6).clamp(1, 15);

            let api = deps
                .client()
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;

            let mut out = Vec::new();
            out.push(format!(
                "repo: {} (account=@{}, live_web={})",
                slug.name_with_owner(),
                snap.login.as_deref().unwrap_or("unknown"),
                snap.capabilities.has_web_session
            ));
            if let Some(ref b) = branch {
                match api.find_open_pr_for_branch(&slug, b).await {
                    Ok(Some(pr)) => out.push(format!(
                        "pr: #{} {:?} {} ({} -> {}) {}",
                        pr.number, pr.state, pr.title, pr.head_ref, pr.base_ref, pr.html_url
                    )),
                    Ok(None) => out.push(format!("branch: {b} (no open PR)")),
                    Err(err) => out.push(format!("pr lookup warning: {err}")),
                }
            }

            let runs = api
                .list_workflow_runs(&slug, head_sha.as_deref(), limit)
                .await
                .map_err(|err| exec_failure(format!("list_workflow_runs failed: {err}"), None))?;

            if runs.is_empty() {
                out.push("runs: none".into());
            } else {
                out.push(format!("runs ({}):", runs.len()));
                for (idx, run) in runs.iter().enumerate() {
                    out.push(format!(
                        "- run_id={} status={:?} conclusion={:?} workflow={} title={}",
                        run.id, run.status, run.conclusion, run.workflow_name, run.display_title
                    ));
                    if idx < 2
                        && let Ok(jobs) = api.list_run_jobs(&slug, run.id).await
                    {
                        for job in jobs {
                            let failed_step = job
                                .steps
                                .iter()
                                .find(|s| {
                                    matches!(
                                        s.conclusion,
                                        Some(
                                            qaqh_github::types::RunConclusion::Failure
                                                | qaqh_github::types::RunConclusion::TimedOut
                                        )
                                    )
                                })
                                .map(|s| format!(" failed_step=#{} {}", s.number, s.name))
                                .unwrap_or_default();
                            out.push(format!(
                                "    job_id={} status={:?} conclusion={:?} name={}{}",
                                job.id, job.status, job.conclusion, job.name, failed_step
                            ));
                        }
                    }
                }
            }

            let text = out.join("\n");
            Ok(ToolArtifact::WebDocument {
                url: format!("https://github.com/{}/actions", slug.name_with_owner()),
                content: ContentRef2::Inline { text },
            })
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct CiLogsArgs {
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Workflow run id.
    pub run_id: u64,
    /// Specific job id (check_run id). If omitted, picks the first running or failed job in the run.
    #[serde(default)]
    pub job_id: Option<u64>,
    /// Maximum tail lines to return (default 120, max 400).
    #[serde(default)]
    pub max_lines: Option<usize>,
}

pub(crate) struct GitHubCiLogsTool {
    deps: GitHubToolDeps,
}

impl GitHubCiLogsTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubCiLogsTool {
    type Args = CiLogsArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_ci_logs").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "Fetch bounded, ANSI-stripped GitHub Actions job logs. Uses live web backscroll for in-progress jobs when Web session is present, and official REST logs for completed jobs.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::ReadOnly,
            capabilities: READ_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(900),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "ci", "logs", "backscroll", "actions", "debug"]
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
            let (snap, _, _) = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let max_lines = args.max_lines.unwrap_or(DEFAULT_LOG_LINES).clamp(10, MAX_LOG_LINES);
            let client = deps.client();
            let api = client
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;

            let jobs = api
                .list_run_jobs(&slug, args.run_id)
                .await
                .map_err(|err| exec_failure(format!("list_run_jobs failed: {err}"), None))?;
            let target_job = match args.job_id {
                Some(jid) => jobs.into_iter().find(|j| j.id == jid),
                None => jobs
                    .iter()
                    .find(|j| j.status.is_active())
                    .or_else(|| {
                        jobs.iter().find(|j| {
                            matches!(
                                j.conclusion,
                                Some(
                                    qaqh_github::types::RunConclusion::Failure
                                        | qaqh_github::types::RunConclusion::TimedOut
                                )
                            )
                        })
                    })
                    .or_else(|| jobs.first())
                    .cloned(),
            }
            .ok_or_else(|| exec_failure(format!("no matching job found in run {}", args.run_id), None))?;

            let body = if target_job.status.is_active() {
                if !snap.capabilities.has_web_session {
                    let steps: Vec<String> = target_job
                        .steps
                        .iter()
                        .map(|s| format!("#{} {:?} {}", s.number, s.status, s.name))
                        .collect();
                    format!(
                        "job {} ({}) is currently {:?}, and Web session is not imported so live backscroll logs are unavailable (official REST returns 404 while running).\nSteps:\n{}",
                        target_job.id,
                        target_job.name,
                        target_job.status,
                        steps.join("\n")
                    )
                } else {
                    snapshot_live_backscroll(&client, &slug, args.run_id, target_job.id, max_lines)
                        .await?
                }
            } else {
                let raw = api
                    .get_job_logs(&slug, target_job.id)
                    .await
                    .map_err(|err| exec_failure(format!("get_job_logs failed: {err}"), None))?;
                let clean = strip_ansi_csi(&raw);
                format!(
                    "job_id={} name={} status={:?} conclusion={:?}\n{}",
                    target_job.id,
                    target_job.name,
                    target_job.status,
                    target_job.conclusion,
                    clip_tail(&clean, max_lines, MAX_LOG_CHARS)
                )
            };

            Ok(ToolArtifact::WebDocument {
                url: format!(
                    "https://github.com/{}/actions/runs/{}/job/{}",
                    slug.name_with_owner(),
                    args.run_id,
                    target_job.id
                ),
                content: ContentRef2::Inline { text: body },
            })
        })
    }
}

async fn snapshot_live_backscroll(
    client: &qaqh_github::GitHubClient,
    slug: &RepoSlug,
    run_id: u64,
    job_id: u64,
    max_lines: usize,
) -> Result<String, qaqh_tool_core::v2::ToolFailure> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<LiveEvent>(64);
    let cfg = TailConfig {
        max_duration: Some(Duration::from_secs(4)),
        enable_alive: false,
        ..TailConfig::default()
    };
    let collect = tokio::spawn(async move {
        let mut lines = Vec::new();
        let mut step_summary = Vec::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                LiveEvent::StepsUpdated(steps) => {
                    step_summary = steps
                        .into_iter()
                        .map(|s| format!("#{} {:?} {}", s.number, s.status, s.name))
                        .collect();
                }
                LiveEvent::BackscrollLines {
                    step_number,
                    step_name,
                    lines: chunk,
                } => {
                    for item in chunk {
                        lines.push(format!("[#{step_number} {step_name}] {}", item.line));
                    }
                }
                LiveEvent::Done => break,
                LiveEvent::AliveMessage { .. } | LiveEvent::Degraded(_) => {}
            }
        }
        (step_summary, lines)
    });
    let _ = client
        .tail_job_live(slug, run_id, Some(job_id), cfg, tx)
        .await;
    let (steps, lines) = collect
        .await
        .map_err(|err| exec_failure(format!("live log collector failed: {err}"), None))?;
    let mut sections = vec![format!("source: live_backscroll (run={run_id} job={job_id})")];
    if !steps.is_empty() {
        sections.push(format!("steps:\n{}", steps.join("\n")));
    }
    let joined = lines.join("\n");
    sections.push(format!(
        "logs:\n{}",
        clip_tail(&joined, max_lines, MAX_LOG_CHARS)
    ));
    Ok(sections.join("\n\n"))
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct CiControlArgs {
    /// Repository in `owner/repo` form. Defaults to current workspace's `origin` remote.
    #[serde(default)]
    pub repo: Option<String>,
    /// Workflow run id.
    pub run_id: u64,
    /// Action to perform: `rerun_failed`, `rerun_all`, or `cancel`.
    pub action: String,
}

pub(crate) struct GitHubCiControlTool {
    deps: GitHubToolDeps,
}

impl GitHubCiControlTool {
    pub(crate) fn new(deps: GitHubToolDeps) -> Self {
        Self { deps }
    }
}

impl AsyncTool for GitHubCiControlTool {
    type Args = CiControlArgs;

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: ToolName::new("github_ci_control").expect("valid static tool name"),
            domain: ToolDomain::Web,
            description: "Control a GitHub Actions workflow run (`rerun_failed`, `rerun_all`, or `cancel`). Requires explicit user approval.".into(),
            category: ToolCategory::Net,
            risk: ToolRisk::Write,
            capabilities: WRITE_NET_CAPS,
            output_budget: OutputBudget::default(),
            default_timeout: Duration::from_secs(60),
        }
    }

    fn search_tags(&self) -> &'static [&'static str] {
        &["github", "ci", "rerun", "cancel", "workflow", "actions"]
    }

    fn mode_membership(&self) -> ToolModeMembership {
        ToolModeMembership {
            standard_direct: true,
            ..ToolModeMembership::NONE
        }
    }

    fn auto_approve(&self) -> bool {
        false
    }

    fn resources(&self, _args: &Self::Args) -> ResourceScope {
        ResourceScope::None
    }

    fn run(&self, ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
        let deps = self.deps.clone();
        Box::pin(async move {
            let action = args.action.trim();
            if !matches!(action, "rerun_failed" | "rerun_all" | "cancel") {
                return Err(field_failure(
                    "action",
                    "expected one of `rerun_failed`, `rerun_all`, or `cancel`",
                ));
            }
            let _ = ensure_oauth_interactive(&deps, &ctx, false).await?;
            let slug = resolve_repo_slug(args.repo.as_deref(), &ctx.workspace_root)?;
            let api = deps
                .client()
                .api_client()
                .map_err(|err| exec_failure(format!("GitHub API client unavailable: {err}"), None))?;

            match action {
                "rerun_failed" => api.rerun_failed_jobs(&slug, args.run_id).await,
                "rerun_all" => api.rerun_workflow_run(&slug, args.run_id).await,
                "cancel" => api.cancel_workflow_run(&slug, args.run_id).await,
                _ => unreachable!(),
            }
            .map_err(|err| exec_failure(format!("github_ci_control({action}) failed: {err}"), None))?;

            Ok(ToolArtifact::ControlAck {
                tool: "github_ci_control".into(),
                message: format!(
                    "Submitted `{action}` for {} run #{}",
                    slug.name_with_owner(),
                    args.run_id
                ),
            })
        })
    }
}

pub(crate) fn resolve_repo_slug(
    explicit: Option<&str>,
    workspace_root: &Path,
) -> Result<RepoSlug, qaqh_tool_core::v2::ToolFailure> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return RepoSlug::parse(raw)
            .map_err(|err| field_failure("repo", format!("invalid owner/repo {raw:?}: {err}")));
    }
    let remote = git_stdout(workspace_root, &["remote", "get-url", "origin"]).ok_or_else(|| {
        exec_failure(
            "could not determine GitHub repository from workspace `origin` remote",
            Some("Pass `repo: \"owner/repo\"` explicitly.".into()),
        )
    })?;
    RepoSlug::from_remote_url(&remote).ok_or_else(|| {
        exec_failure(
            format!("origin remote {remote:?} is not a GitHub repository"),
            Some("Pass `repo: \"owner/repo\"` explicitly.".into()),
        )
    })
}

fn git_stdout(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, _) in std::env::vars_os() {
        let upper = k.to_string_lossy().to_ascii_uppercase();
        if upper.contains("TOKEN") || upper.contains("SECRET") || upper.contains("KEY") {
            cmd.env_remove(&k);
        }
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn clip_tail(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let tail_slice = if lines.len() > max_lines {
        lines.get(lines.len() - max_lines..).unwrap_or(&lines)
    } else {
        &lines
    };
    let joined = tail_slice.join("\n");
    let count = joined.chars().count();
    if count <= max_chars {
        return joined;
    }
    let skip = count - max_chars;
    let clipped: String = joined.chars().skip(skip).collect();
    format!("...[truncated]\n{clipped}")
}
