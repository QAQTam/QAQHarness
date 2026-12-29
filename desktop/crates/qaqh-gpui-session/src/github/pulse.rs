//! 当前工作树在 GitHub 上的脉搏：仓库、当前分支 PR、HEAD SHA 的检查与日志。
//! 底层直连顶层共享库 `qaqh-github`（OAuth REST 稳定主链路 + WebSession 实时增强自动降级），零 `gh` CLI 依赖。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::{AsyncApp, Context};
use qaqh_github::types::{validate_git_branch, validate_git_sha};

use crate::store::SessionStore;

use super::pulse_map::{
    clip_log, first_failed_step, is_bad, map_job, map_pull, map_runs, pick_default_job, sort_jobs,
};
use super::runner::{RemoteResolveError, resolve_origin_slug, run_on_tokio, shared_client};
use super::types::{ActionConclusion, ActionRunStatus, run_badge};

const PULSE_TICK: Duration = Duration::from_secs(1);
const TTL_ACTIVE: Duration = Duration::from_secs(15);
const TTL_OPEN_PR: Duration = Duration::from_secs(45);
const TTL_QUIET: Duration = Duration::from_secs(300);
const TTL_FAULT: Duration = Duration::from_secs(15);
pub(crate) const LOG_TAIL_LINES: usize = 160;
pub(crate) const MAX_RUNS: usize = 12;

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
    pub number: u64,
    pub name: String,
    pub status: ActionRunStatus,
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

    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            ActionRunStatus::Queued | ActionRunStatus::InProgress
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobLogState {
    pub job_id: u64,
    pub text: Option<String>,
    pub truncated: bool,
    pub loading: bool,
    pub fault: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunDetail {
    pub run_id: u64,
    pub status: ActionRunStatus,
    pub conclusion: Option<ActionConclusion>,
    pub jobs: Vec<JobPulse>,
    pub failed_step: Option<String>,
}

#[derive(Default)]
pub struct PulseState {
    pub key: Option<PulseKey>,
    pub snapshot: Option<PulseSnapshot>,
    pub fetched_at: Option<Instant>,
    pub fault: Option<PulseFault>,
    pub fetching: bool,
    pub selected: Option<u64>,
    pub user_selected_run: bool,
    pub selected_job: Option<u64>,
    pub steps_collapsed: bool,
    pub detail: Option<RunDetail>,
    pub detail_fault: Option<String>,
    pub detail_loading: bool,
    pub job_log: Option<JobLogState>,
    generation: u64,
    detail_generation: u64,
    job_log_generation: u64,
}

impl PulseState {
    fn bind_key(&mut self, key: PulseKey) {
        self.key = Some(key);
        self.snapshot = None;
        self.fault = None;
        self.fetched_at = None;
        self.selected = None;
        self.user_selected_run = false;
        self.selected_job = None;
        self.steps_collapsed = false;
        self.detail = None;
        self.detail_fault = None;
        self.detail_loading = false;
        self.job_log = None;
    }

    fn note_blocked(&mut self, fault: PulseFault) {
        if self.fault.as_ref() == Some(&fault) && self.snapshot.is_none() && !self.fetching {
            return;
        }
        self.snapshot = None;
        self.selected = None;
        self.user_selected_run = false;
        self.selected_job = None;
        self.detail = None;
        self.detail_fault = None;
        self.detail_loading = false;
        self.job_log = None;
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
        let auto_active_id = (!self.user_selected_run)
            .then(|| {
                self.snapshot.as_ref().and_then(|snap| {
                    snap.checks
                        .iter()
                        .find(|c| {
                            matches!(
                                c.status,
                                ActionRunStatus::InProgress | ActionRunStatus::Queued
                            )
                        })
                        .map(|c| c.id)
                })
            })
            .flatten();

        if !selected_ok {
            self.selected = auto_active_id.or_else(|| {
                self.snapshot
                    .as_ref()
                    .and_then(|snap| snap.checks.first().map(|check| check.id))
            });
            self.selected_job = None;
            self.detail = None;
            self.detail_fault = None;
            self.detail_loading = false;
            self.job_log = None;
            return;
        }
        if let Some(active_id) = auto_active_id
            && self.selected != Some(active_id)
        {
            self.selected = Some(active_id);
            self.selected_job = None;
            self.steps_collapsed = false;
            self.detail = None;
            self.detail_fault = None;
            self.detail_loading = false;
            self.job_log = None;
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
            self.job_log = None;
        }
    }

    fn reconcile_job_selection(&mut self) -> Option<JobPulse> {
        let jobs = &self.detail.as_ref()?.jobs;
        if let Some(current) = self.selected_job
            && let Some(job) = jobs.iter().find(|j| j.id == current)
        {
            return Some(job.clone());
        }
        let picked = pick_default_job(jobs).cloned();
        self.selected_job = picked.as_ref().map(|j| j.id);
        picked
    }
}

pub(crate) fn git_branch_ok(raw: &str) -> bool {
    validate_git_branch(raw)
}

pub(crate) fn git_sha_ok(raw: &str) -> bool {
    validate_git_sha(raw)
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
        self.github.pulse.job_log = None;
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
        self.github.pulse.user_selected_run = true;
        self.github.pulse.selected_job = None;
        self.github.pulse.steps_collapsed = false;
        self.github.pulse.detail = None;
        self.github.pulse.detail_fault = None;
        self.github.pulse.detail_loading = false;
        self.github.pulse.job_log = None;
        self.github.pulse.detail_generation = self.github.pulse.detail_generation.wrapping_add(1);
        self.github.pulse.job_log_generation = self.github.pulse.job_log_generation.wrapping_add(1);
        self.start_detail_fetch(cx);
        self.sync_github_live_tail(cx);
        cx.notify();
    }

    pub fn select_github_job(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self
            .github
            .pulse
            .detail
            .as_ref()
            .and_then(|detail| detail.jobs.iter().find(|job| job.id == job_id))
            .cloned()
        else {
            return;
        };
        if self.github.pulse.selected_job == Some(job_id) {
            self.github.pulse.steps_collapsed = !self.github.pulse.steps_collapsed;
            cx.notify();
            return;
        }
        self.github.pulse.selected_job = Some(job_id);
        self.github.pulse.steps_collapsed = false;
        if job.is_active() {
            self.github.pulse.job_log = None;
            self.github.pulse.job_log_generation =
                self.github.pulse.job_log_generation.wrapping_add(1);
            self.sync_github_live_tail(cx);
        } else {
            self.sync_github_live_tail(cx);
            self.start_job_log_fetch(job_id, cx);
        }
        cx.notify();
    }

    pub fn toggle_github_steps(&mut self, cx: &mut Context<Self>) {
        self.github.pulse.steps_collapsed = !self.github.pulse.steps_collapsed;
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
                        });
                        store.github.pulse.detail_fault = None;
                        let picked = store.github.pulse.reconcile_job_selection();
                        if let Some(log_job_id) = body.log_job_id
                            && store.github.pulse.selected_job == Some(log_job_id)
                        {
                            store.github.pulse.job_log = Some(JobLogState {
                                job_id: log_job_id,
                                text: body.log_tail,
                                truncated: body.log_truncated,
                                loading: false,
                                fault: None,
                            });
                        } else if let Some(job) = picked
                            && !job.is_active()
                        {
                            store.start_job_log_fetch(job.id, cx);
                        }
                        store.sync_github_live_tail(cx);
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

    fn start_job_log_fetch(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if self
            .github
            .pulse
            .job_log
            .as_ref()
            .is_some_and(|log| log.job_id == job_id && (log.loading || log.text.is_some()))
        {
            return;
        }
        let Some(repo_name) = self
            .github
            .pulse
            .snapshot
            .as_ref()
            .map(|snap| snap.repo.name_with_owner.clone())
        else {
            return;
        };
        self.github.pulse.job_log_generation = self.github.pulse.job_log_generation.wrapping_add(1);
        let generation = self.github.pulse.job_log_generation;
        self.github.pulse.job_log = Some(JobLogState {
            job_id,
            text: None,
            truncated: false,
            loading: true,
            fault: None,
        });
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = load_job_log(repo_name, job_id).await;
            let _ = weak.update(cx, |store, cx| {
                if store.github.pulse.job_log_generation != generation
                    || store.github.pulse.selected_job != Some(job_id)
                {
                    return;
                }
                match result {
                    Ok((text, truncated)) => {
                        store.github.pulse.job_log = Some(JobLogState {
                            job_id,
                            text: Some(text),
                            truncated,
                            loading: false,
                            fault: None,
                        });
                    }
                    Err(fault) => {
                        store.github.pulse.job_log = Some(JobLogState {
                            job_id,
                            text: None,
                            truncated: false,
                            loading: false,
                            fault: Some(fault),
                        });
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
    log_job_id: Option<u64>,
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

        let (log_job_id, log_tail, log_truncated) = if fetch_log {
            if let Some(failed_job) = jobs.iter().find(|job| is_bad(job.conclusion)) {
                match api.get_job_logs(&slug, failed_job.id).await {
                    Ok(raw) => {
                        let (clipped, trunc) = clip_log(&raw, LOG_TAIL_LINES);
                        (Some(failed_job.id), Some(clipped), trunc)
                    }
                    Err(_) => (None, None, false),
                }
            } else {
                (None, None, false)
            }
        } else {
            (None, None, false)
        };

        Ok(DetailBody {
            jobs,
            failed_step,
            log_job_id,
            log_tail,
            log_truncated,
        })
    })
    .await
    .map_err(PulseFault::Failed)?
}

async fn load_job_log(repo_name: String, job_id: u64) -> Result<(String, bool), String> {
    let slug = qaqh_github::types::RepoSlug::parse(&repo_name).map_err(|err| err.to_string())?;
    let client = shared_client();
    run_on_tokio(async move {
        let api = client.api_client().map_err(|err| err.to_string())?;
        let raw = api
            .get_job_logs(&slug, job_id)
            .await
            .map_err(|err| err.to_string())?;
        Ok(clip_log(&raw, LOG_TAIL_LINES))
    })
    .await?
}

#[cfg(test)]
#[path = "pulse_tests.rs"]
mod tests;
