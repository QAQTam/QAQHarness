//! 当前工作树在 GitHub 上的脉搏：仓库、当前分支 PR、HEAD SHA 的检查与日志。
//! 底层直连顶层共享库 `qaqh-github`（OAuth REST 稳定主链路 + WebSession 实时增强自动降级），零 `gh` CLI 依赖。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::{AsyncApp, Context};
use qaqh_github::types::{
    JobSummary, PullState, PullSummary, ReviewDecision as SharedReview, RunConclusion, RunStatus,
    WorkflowRunSummary, validate_git_branch, validate_git_sha,
};

use crate::store::SessionStore;

use super::runner::{RemoteResolveError, resolve_origin_slug, run_on_tokio, shared_client};
use super::types::{ActionConclusion, ActionRunStatus, run_badge};

const PULSE_TICK: Duration = Duration::from_secs(1);
const TTL_ACTIVE: Duration = Duration::from_secs(15);
const TTL_OPEN_PR: Duration = Duration::from_secs(45);
const TTL_QUIET: Duration = Duration::from_secs(300);
const TTL_FAULT: Duration = Duration::from_secs(15);
pub(crate) const LOG_TAIL_LINES: usize = 80;
const MAX_RUNS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PulseKey {
    pub cwd: PathBuf,
    pub branch: Option<String>,
    pub sha: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PulseFault {
    NoWorkspace,
    Git(String),
    NotGitHub(String),
    Failed(String),
}

impl PulseFault {
    pub fn message(&self) -> String {
        match self {
            Self::NoWorkspace => "没有工作区目录".into(),
            Self::Git(msg) | Self::NotGitHub(msg) | Self::Failed(msg) => msg.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    Other(String),
}

impl ReviewDecision {
    pub fn label(&self) -> &str {
        match self {
            Self::Approved => "Approved",
            Self::ChangesRequested => "Changes",
            Self::ReviewRequired => "Review",
            Self::Other(raw) => raw,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoPulse {
    pub name_with_owner: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullPulse {
    pub number: u64,
    pub title: String,
    pub is_draft: bool,
    pub head: String,
    pub base: String,
    pub url: String,
    pub review: Option<ReviewDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckPulse {
    pub id: u64,
    pub name: String,
    pub status: ActionRunStatus,
    pub conclusion: Option<ActionConclusion>,
    pub url: String,
    pub duration_secs: Option<u64>,
}

impl CheckPulse {
    pub fn badge(&self) -> &'static str {
        run_badge(self.status, self.conclusion)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PulseSnapshot {
    pub repo: RepoPulse,
    pub detached: bool,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub pull: Option<PullPulse>,
    pub checks: Vec<CheckPulse>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepPulse {
    pub name: String,
    pub conclusion: Option<ActionConclusion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobPulse {
    pub id: u64,
    pub name: String,
    pub status: ActionRunStatus,
    pub conclusion: Option<ActionConclusion>,
    pub steps: Vec<StepPulse>,
}

impl JobPulse {
    pub fn badge(&self) -> &'static str {
        run_badge(self.status, self.conclusion)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunDetail {
    pub run_id: u64,
    pub status: ActionRunStatus,
    pub conclusion: Option<ActionConclusion>,
    pub jobs: Vec<JobPulse>,
    pub failed_step: Option<String>,
    pub log_tail: Option<String>,
    pub log_truncated: bool,
}

#[derive(Default)]
pub struct PulseState {
    pub key: Option<PulseKey>,
    pub snapshot: Option<PulseSnapshot>,
    pub fetched_at: Option<Instant>,
    pub fault: Option<PulseFault>,
    pub fetching: bool,
    pub selected: Option<u64>,
    pub detail: Option<RunDetail>,
    pub detail_fault: Option<String>,
    pub detail_loading: bool,
    generation: u64,
    detail_generation: u64,
}

impl PulseState {
    fn bind_key(&mut self, key: PulseKey) {
        self.key = Some(key);
        self.snapshot = None;
        self.fault = None;
        self.fetched_at = None;
        self.selected = None;
        self.detail = None;
        self.detail_fault = None;
        self.detail_loading = false;
    }

    fn note_blocked(&mut self, fault: PulseFault) {
        if self.fault.as_ref() == Some(&fault) && self.snapshot.is_none() && !self.fetching {
            return;
        }
        self.snapshot = None;
        self.selected = None;
        self.detail = None;
        self.detail_fault = None;
        self.detail_loading = false;
        self.fault = Some(fault);
        self.fetching = false;
    }

    fn is_due(&self) -> bool {
        let Some(at) = self.fetched_at else {
            return true;
        };
        at.elapsed() >= self.ttl()
    }

    fn ttl(&self) -> Duration {
        if self.fault.is_some() {
            return TTL_FAULT;
        }
        let Some(snap) = &self.snapshot else {
            return TTL_ACTIVE;
        };
        if snap.checks.iter().any(|check| {
            matches!(
                check.status,
                ActionRunStatus::Queued | ActionRunStatus::InProgress
            )
        }) {
            TTL_ACTIVE
        } else if snap.pull.is_some() {
            TTL_OPEN_PR
        } else {
            TTL_QUIET
        }
    }

    fn reconcile_selection(&mut self) {
        let selected_ok = self.selected.is_some_and(|id| {
            self.snapshot
                .as_ref()
                .is_some_and(|snap| snap.checks.iter().any(|check| check.id == id))
        });
        if !selected_ok {
            self.selected = self
                .snapshot
                .as_ref()
                .and_then(|snap| snap.checks.first().map(|check| check.id));
            self.detail = None;
            self.detail_fault = None;
            self.detail_loading = false;
            return;
        }
        let stale = self.detail.as_ref().is_some_and(|detail| {
            self.snapshot
                .as_ref()
                .and_then(|snap| snap.checks.iter().find(|check| check.id == detail.run_id))
                .is_none_or(|check| {
                    check.status != detail.status || check.conclusion != detail.conclusion
                })
        });
        if stale {
            self.detail = None;
            self.detail_fault = None;
        }
    }
}

pub(crate) fn git_branch_ok(raw: &str) -> bool {
    validate_git_branch(raw)
}

pub(crate) fn git_sha_ok(raw: &str) -> bool {
    validate_git_sha(raw)
}

pub(crate) fn clip_log(raw: &str, max_lines: usize) -> (String, bool) {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() <= max_lines {
        return (lines.join("\n"), false);
    }
    let start = lines.len() - max_lines;
    (lines[start..].join("\n"), true)
}

fn needs_log(check: &CheckPulse) -> bool {
    matches!(
        check.conclusion,
        Some(
            ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired
        )
    )
}

fn workspace_dir(store: &SessionStore) -> Option<PathBuf> {
    store
        .code_panel
        .local_root()
        .or_else(|| store.code_panel.cwd.clone())
}

impl SessionStore {
    pub fn refresh_github_pulse(&mut self, cx: &mut Context<Self>) {
        self.github.pulse.fetched_at = None;
        self.github.pulse.generation = self.github.pulse.generation.wrapping_add(1);
        self.github.pulse.fetching = false;
        self.github.pulse.detail_fault = None;
        self.github.pulse.detail = None;
        self.git_state
            .refresh_status(&self.session_id, &self.requests);
        self.check_github_auth(true, cx);
        self.ensure_pulse_fetch(cx);
        self.sync_github_live_tail(cx);
        cx.notify();
    }

    pub fn select_github_check(&mut self, run_id: u64, cx: &mut Context<Self>) {
        let known = self
            .github
            .pulse
            .snapshot
            .as_ref()
            .is_some_and(|snap| snap.checks.iter().any(|check| check.id == run_id));
        if !known {
            return;
        }
        self.github.pulse.selected = Some(run_id);
        self.github.pulse.detail = None;
        self.github.pulse.detail_fault = None;
        self.github.pulse.detail_loading = false;
        self.github.pulse.detail_generation = self.github.pulse.detail_generation.wrapping_add(1);
        self.start_detail_fetch(cx);
        self.sync_github_live_tail(cx);
        cx.notify();
    }

    pub(crate) fn sync_github_pulse(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.github.pulse_poll = None;
            self.github.live_tail.stop();
            return;
        }
        if self.github.auth_status.is_none() {
            self.check_github_auth(false, cx);
        }
        self.ensure_pulse_fetch(cx);
        self.sync_github_live_tail(cx);
        if self.github.pulse_poll.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        self.github.pulse_poll = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(PULSE_TICK).await;
                let keep = weak
                    .update(cx, |store, cx| {
                        let still = store.github.drawer_open;
                        if !still {
                            store.github.pulse_poll = None;
                            store.github.live_tail.stop();
                            return false;
                        }
                        store.ensure_pulse_fetch(cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    pub(crate) fn ensure_pulse_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(cwd) = workspace_dir(self) else {
            self.github.pulse.note_blocked(PulseFault::NoWorkspace);
            return;
        };
        let Some((detached, branch_text, sha_text)) =
            self.git_state.status.as_ref().map(|status| {
                (
                    status.detached,
                    status.branch.clone(),
                    status.head_sha.clone(),
                )
            })
        else {
            if let Some(err) = self.git_state.status_error.clone() {
                self.github.pulse.note_blocked(PulseFault::Git(err));
                return;
            }
            if !self.git_state.status_loading {
                self.git_state
                    .refresh_status(&self.session_id, &self.requests);
            }
            return;
        };
        let branch_owned = if detached {
            None
        } else if git_branch_ok(&branch_text) {
            Some(branch_text)
        } else {
            self.github
                .pulse
                .note_blocked(PulseFault::Failed("分支名无法用于查询".into()));
            return;
        };
        let sha_owned = match sha_text.as_deref() {
            Some(raw) if git_sha_ok(raw) => Some(raw.to_owned()),
            Some(_) => {
                self.github
                    .pulse
                    .note_blocked(PulseFault::Failed("HEAD 不是合法提交".into()));
                return;
            }
            None => None,
        };
        let same_key = self.github.pulse.key.as_ref().is_some_and(|key| {
            key.cwd == cwd && key.branch == branch_owned && key.sha == sha_owned
        });
        if !same_key {
            self.github.pulse.bind_key(PulseKey {
                cwd: cwd.clone(),
                branch: branch_owned.clone(),
                sha: sha_owned.clone(),
            });
            self.github.live_tail.reset();
            self.github.pulse.generation = self.github.pulse.generation.wrapping_add(1);
            self.github.pulse.fetching = false;
        }
        self.maybe_start_detail(cx);
        if self.github.pulse.fetching || !self.github.pulse.is_due() {
            return;
        }
        if !self
            .github
            .auth_status
            .as_ref()
            .is_some_and(super::runner::GhAuthStatus::is_ready)
        {
            if self.github.auth_status.is_none() {
                self.check_github_auth(false, cx);
            }
            return;
        }
        self.github.pulse.fetching = true;
        self.github.pulse.generation = self.github.pulse.generation.wrapping_add(1);
        let generation = self.github.pulse.generation;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result =
                load_snapshot(&cwd, detached, branch_owned.clone(), sha_owned.clone(), &cx).await;
            let _ = weak.update(cx, |store, cx| {
                if store.github.pulse.generation != generation {
                    return;
                }
                store.github.pulse.fetching = false;
                match result {
                    Ok(snap) => {
                        store.github.pulse.snapshot = Some(snap);
                        store.github.pulse.fault = None;
                        store.github.pulse.fetched_at = Some(Instant::now());
                        store.github.pulse.reconcile_selection();
                        store.maybe_start_detail(cx);
                        store.sync_github_live_tail(cx);
                    }
                    Err(fault) => {
                        store.github.pulse.fault = Some(fault);
                        store.github.pulse.fetched_at = Some(Instant::now());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn maybe_start_detail(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.github.pulse.selected else {
            return;
        };
        if self.github.pulse.detail_loading || self.github.pulse.detail_fault.is_some() {
            return;
        }
        let matches = self.github.pulse.detail.as_ref().is_some_and(|detail| {
            self.github
                .pulse
                .snapshot
                .as_ref()
                .and_then(|snap| snap.checks.iter().find(|check| check.id == id))
                .is_some_and(|check| {
                    detail.run_id == id
                        && detail.status == check.status
                        && detail.conclusion == check.conclusion
                })
        });
        if matches {
            return;
        }
        self.github.pulse.detail = None;
        self.start_detail_fetch(cx);
    }

    fn start_detail_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.github.pulse.selected else {
            return;
        };
        let Some(snap) = self.github.pulse.snapshot.as_ref() else {
            return;
        };
        let Some(check) = snap.checks.iter().find(|check| check.id == id).cloned() else {
            return;
        };
        let repo_name = snap.repo.name_with_owner.clone();
        if self.github.pulse.detail_loading {
            return;
        }
        self.github.pulse.detail_loading = true;
        self.github.pulse.detail_generation = self.github.pulse.detail_generation.wrapping_add(1);
        let generation = self.github.pulse.detail_generation;
        let fetch_log = needs_log(&check);
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = load_detail(repo_name, id, fetch_log).await;
            let _ = weak.update(cx, |store, cx| {
                if store.github.pulse.detail_generation != generation
                    || store.github.pulse.selected != Some(id)
                {
                    return;
                }
                store.github.pulse.detail_loading = false;
                match result {
                    Ok(body) => {
                        store.github.pulse.detail = Some(RunDetail {
                            run_id: id,
                            status: check.status,
                            conclusion: check.conclusion,
                            jobs: body.jobs,
                            failed_step: body.failed_step,
                            log_tail: body.log_tail,
                            log_truncated: body.log_truncated,
                        });
                        store.github.pulse.detail_fault = None;
                    }
                    Err(fault) => {
                        store.github.pulse.detail = None;
                        store.github.pulse.detail_fault = Some(fault.message());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

struct DetailBody {
    jobs: Vec<JobPulse>,
    failed_step: Option<String>,
    log_tail: Option<String>,
    log_truncated: bool,
}

async fn load_snapshot(
    cwd: &Path,
    detached: bool,
    branch: Option<String>,
    sha: Option<String>,
    cx: &AsyncApp,
) -> Result<PulseSnapshot, PulseFault> {
    let slug = resolve_origin_slug(cwd, cx).await.map_err(|err| match err {
        RemoteResolveError::NotGitRepo => PulseFault::Git("当前目录不是 Git 仓库".into()),
        RemoteResolveError::NotGitHub(msg) => PulseFault::NotGitHub(msg),
        RemoteResolveError::Failed(msg) => PulseFault::Failed(msg),
    })?;

    let branch_for_task = branch.clone();
    let sha_for_task = sha.clone();
    let client = shared_client();

    run_on_tokio(async move {
        let api = client
            .api_client()
            .map_err(|err| PulseFault::Failed(err.to_string()))?;
        let repo_summary = api
            .get_repo(&slug)
            .await
            .map_err(|err| PulseFault::Failed(err.to_string()))?;
        let pull = match &branch_for_task {
            Some(name) => api
                .find_open_pr_for_branch(&slug, name)
                .await
                .map_err(|err| PulseFault::Failed(err.to_string()))?
                .map(map_pull),
            None => None,
        };
        let checks = match &sha_for_task {
            Some(commit) => {
                let runs = api
                    .list_workflow_runs(&slug, Some(commit), MAX_RUNS as u8)
                    .await
                    .map_err(|err| PulseFault::Failed(err.to_string()))?;
                map_runs(runs)
            }
            None => Vec::new(),
        };
        Ok(PulseSnapshot {
            repo: RepoPulse {
                name_with_owner: repo_summary.slug.name_with_owner(),
                url: repo_summary.html_url,
            },
            detached,
            branch: branch_for_task,
            head_sha: sha_for_task,
            pull,
            checks,
        })
    })
    .await
    .map_err(PulseFault::Failed)?
}

async fn load_detail(
    repo_name: String,
    run_id: u64,
    fetch_log: bool,
) -> Result<DetailBody, PulseFault> {
    let slug = qaqh_github::types::RepoSlug::parse(&repo_name)
        .map_err(|err| PulseFault::Failed(err.to_string()))?;
    let client = shared_client();

    run_on_tokio(async move {
        let api = client
            .api_client()
            .map_err(|err| PulseFault::Failed(err.to_string()))?;
        let raw_jobs = api
            .list_run_jobs(&slug, run_id)
            .await
            .map_err(|err| PulseFault::Failed(err.to_string()))?;
        let mut jobs: Vec<JobPulse> = raw_jobs.into_iter().map(map_job).collect();
        sort_jobs(&mut jobs);
        let failed_step = first_failed_step(&jobs);

        let (log_tail, log_truncated) = if fetch_log {
            if let Some(failed_job) = jobs.iter().find(|job| is_bad(job.conclusion)) {
                match api.get_job_logs(&slug, failed_job.id).await {
                    Ok(raw) => {
                        let (clipped, trunc) = clip_log(&raw, LOG_TAIL_LINES);
                        (Some(clipped), trunc)
                    }
                    Err(_) => (None, false),
                }
            } else {
                (None, false)
            }
        } else {
            (None, false)
        };

        Ok(DetailBody {
            jobs,
            failed_step,
            log_tail,
            log_truncated,
        })
    })
    .await
    .map_err(PulseFault::Failed)?
}

pub(crate) fn map_pull(pull: PullSummary) -> PullPulse {
    PullPulse {
        number: pull.number,
        title: pull.title,
        is_draft: pull.state == PullState::Draft,
        head: pull.head_ref,
        base: pull.base_ref,
        url: pull.html_url,
        review: pull.review.map(|r| match r {
            SharedReview::Approved => ReviewDecision::Approved,
            SharedReview::ChangesRequested => ReviewDecision::ChangesRequested,
            SharedReview::ReviewRequired => ReviewDecision::ReviewRequired,
            SharedReview::Other(raw) => ReviewDecision::Other(raw),
        }),
    }
}

pub(crate) fn map_runs(runs: Vec<WorkflowRunSummary>) -> Vec<CheckPulse> {
    let mut checks: Vec<CheckPulse> = runs
        .into_iter()
        .take(MAX_RUNS)
        .map(|r| CheckPulse {
            id: r.id,
            name: r.workflow_name,
            status: map_status(r.status),
            conclusion: r.conclusion.map(map_conclusion),
            url: r.html_url,
            duration_secs: None,
        })
        .collect();
    sort_checks(&mut checks);
    checks
}

pub(crate) fn map_job(job: JobSummary) -> JobPulse {
    JobPulse {
        id: job.id,
        name: job.name,
        status: map_status(job.status),
        conclusion: job.conclusion.map(map_conclusion),
        steps: job
            .steps
            .into_iter()
            .map(|s| StepPulse {
                name: s.name,
                conclusion: s.conclusion.map(map_conclusion),
            })
            .collect(),
    }
}

fn map_status(status: RunStatus) -> ActionRunStatus {
    match status {
        RunStatus::Queued | RunStatus::Waiting | RunStatus::Pending | RunStatus::Requested => {
            ActionRunStatus::Queued
        }
        RunStatus::InProgress => ActionRunStatus::InProgress,
        RunStatus::Completed => ActionRunStatus::Completed,
        RunStatus::Unknown => ActionRunStatus::Other,
    }
}

fn map_conclusion(conclusion: RunConclusion) -> ActionConclusion {
    match conclusion {
        RunConclusion::Success => ActionConclusion::Success,
        RunConclusion::Failure | RunConclusion::StartupFailure => ActionConclusion::Failure,
        RunConclusion::Cancelled => ActionConclusion::Cancelled,
        RunConclusion::Skipped => ActionConclusion::Skipped,
        RunConclusion::TimedOut => ActionConclusion::TimedOut,
        RunConclusion::ActionRequired => ActionConclusion::ActionRequired,
        RunConclusion::Neutral => ActionConclusion::Neutral,
        RunConclusion::Stale | RunConclusion::Unknown => ActionConclusion::Other,
    }
}

fn sort_checks(checks: &mut [CheckPulse]) {
    checks.sort_by_key(check_rank);
}

fn sort_jobs(jobs: &mut [JobPulse]) {
    jobs.sort_by_key(|job| conclusion_rank(job.conclusion));
}

fn check_rank(check: &CheckPulse) -> u8 {
    match (check.status, check.conclusion) {
        (
            ActionRunStatus::Completed,
            Some(
                ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired,
            ),
        ) => 0,
        (ActionRunStatus::InProgress, _) => 1,
        (ActionRunStatus::Queued, _) => 2,
        (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => 4,
        _ => 3,
    }
}

fn conclusion_rank(conclusion: Option<ActionConclusion>) -> u8 {
    match conclusion {
        Some(
            ActionConclusion::Failure
            | ActionConclusion::TimedOut
            | ActionConclusion::ActionRequired,
        ) => 0,
        Some(ActionConclusion::Success) => 2,
        _ => 1,
    }
}

pub(crate) fn first_failed_step(jobs: &[JobPulse]) -> Option<String> {
    for job in jobs {
        if let Some(step) = job.steps.iter().find(|step| is_bad(step.conclusion)) {
            return Some(format!("{} · {}", job.name, step.name));
        }
    }
    jobs.iter()
        .find(|job| is_bad(job.conclusion))
        .map(|job| job.name.clone())
}

fn is_bad(conclusion: Option<ActionConclusion>) -> bool {
    matches!(
        conclusion,
        Some(
            ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired
        )
    )
}

#[cfg(test)]
#[path = "pulse_tests.rs"]
mod tests;
