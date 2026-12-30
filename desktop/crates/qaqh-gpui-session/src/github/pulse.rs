//! 当前工作树在 GitHub 上的脉搏：仓库、当前分支 PR、HEAD SHA 的检查与日志。直连 `qaqh-github`。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::{AsyncApp, Context};
use qaqh_github::types::{validate_git_branch, validate_git_sha};

use crate::store::SessionStore;

use super::pulse_cache::{
    BURST_WINDOW, CachedJobLog, GitHubStatusIndicator, PulseCache, PulseMode, compute_mode,
    compute_ttl, is_active_check, should_refresh_detail, summarize_indicator,
};
use super::pulse_map::{
    clip_log, first_failed_step, is_bad, map_job, map_pull, map_runs, pick_default_job, sort_jobs,
};
use super::runner::{RemoteResolveError, resolve_origin_slug, run_on_tokio, shared_client};
use super::types::{ActionConclusion, ActionRunStatus, run_badge};

const PULSE_TICK: Duration = Duration::from_secs(2);
const ALIVE_REFRESH_DEBOUNCE: Duration = Duration::from_millis(1500);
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
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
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
    pub burst_until: Option<Instant>,
    pub last_alive_refresh: Option<Instant>,
    pub fault: Option<PulseFault>,
    pub fetching: bool,
    pub selected: Option<u64>,
    pub user_selected_run: bool,
    pub selected_job: Option<u64>,
    /// 下一次 `select_github_check` 消费，用来钉住深链里的 job。
    pub(super) pending_job_id: Option<u64>,
    pub steps_collapsed: bool,
    pub detail: Option<RunDetail>,
    pub detail_fetched_at: Option<Instant>,
    pub detail_fault: Option<String>,
    pub detail_loading: bool,
    pub job_log: Option<JobLogState>,
    pub cache: PulseCache,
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
        self.burst_until = Some(Instant::now() + BURST_WINDOW);
        self.selected = None;
        self.user_selected_run = false;
        self.selected_job = None;
        self.pending_job_id = None;
        self.steps_collapsed = false;
        self.detail = None;
        self.detail_fetched_at = None;
        self.detail_fault = None;
        self.detail_loading = false;
        self.job_log = None;
        self.cache.clear();
    }

    pub fn trigger_burst(&mut self) {
        self.burst_until = Some(Instant::now() + BURST_WINDOW);
        self.fetched_at = None;
    }

    pub fn mode(&self, drawer_open: bool) -> PulseMode {
        compute_mode(
            drawer_open,
            self.snapshot.as_ref(),
            self.burst_until,
            Instant::now(),
        )
    }

    fn note_blocked(&mut self, fault: PulseFault) {
        if self.fault.as_ref() == Some(&fault) && self.snapshot.is_none() && !self.fetching {
            return;
        }
        self.snapshot = None;
        self.selected = None;
        self.user_selected_run = false;
        self.selected_job = None;
        self.pending_job_id = None;
        self.detail = None;
        self.detail_fetched_at = None;
        self.detail_fault = None;
        self.detail_loading = false;
        self.job_log = None;
        self.cache.clear();
        self.fault = Some(fault);
        self.fetching = false;
    }

    fn is_due(&self, drawer_open: bool, alive_connected: bool) -> bool {
        let Some(at) = self.fetched_at else {
            return true;
        };
        let mode = self.mode(drawer_open);
        let ttl = compute_ttl(
            mode,
            drawer_open,
            alive_connected,
            self.fault.is_some(),
            self.snapshot.as_ref(),
        );
        at.elapsed() >= ttl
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
            if let Some(detail) = &self.detail {
                self.cache.invalidate_detail(detail.run_id);
            }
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
    /// 顶栏 GitHub 入口图标的轻量状态摘要（后台预加载后即自动点亮）。
    pub fn github_status_indicator(&self) -> Option<GitHubStatusIndicator> {
        self.github
            .pulse
            .snapshot
            .as_ref()
            .and_then(summarize_indicator)
    }

    pub fn on_github_surface_opened(&mut self, cx: &mut Context<Self>) {
        if self.github.auth_status.is_none() {
            self.check_github_auth(false, cx);
        }
        let alive = self.github.live_tail.alive_connected;
        let due = self.github.pulse.is_due(false, alive);
        self.ensure_pulse_fetch_with(false, cx);
        if !due {
            self.github.pulse.fetched_at = Some(Instant::now());
        }
        self.sync_github_live_tail(cx);
    }

    /// 收到 `alive.github.com` 推送的状态变化后，立即节流刷新外层 Runs / Jobs，消除左右状态脱节。
    pub(crate) fn trigger_github_alive_refresh(&mut self, cx: &mut Context<Self>) {
        if self
            .github
            .pulse
            .last_alive_refresh
            .is_some_and(|at| at.elapsed() < ALIVE_REFRESH_DEBOUNCE)
        {
            return;
        }
        self.github.pulse.last_alive_refresh = Some(Instant::now());
        self.github.pulse.fetched_at = None;
        self.github.pulse.detail_fetched_at = None;
        if let Some(run_id) = self.github.pulse.selected {
            self.github.pulse.cache.invalidate_detail(run_id);
        }
        self.ensure_pulse_fetch(cx);
    }

    /// 无感刷新：保留屏幕现有 Runs / Jobs / Steps / 实时日志，仅在后台静默重拉并就地差异更新。
    pub fn refresh_github_pulse(&mut self, cx: &mut Context<Self>) {
        self.github.pulse.fetched_at = None;
        self.github.pulse.detail_fetched_at = None;
        self.github.pulse.detail_fault = None;
        if let Some(run_id) = self.github.pulse.selected {
            self.github.pulse.cache.invalidate_detail(run_id);
        }
        self.git_state
            .refresh_status(&self.session_id, &self.requests);
        if !self
            .github
            .auth_status
            .as_ref()
            .is_some_and(super::runner::GhAuthStatus::is_ready)
        {
            self.check_github_auth(true, cx);
        }
        self.ensure_pulse_fetch(cx);
        self.sync_github_live_tail(cx);
        cx.notify();
    }

    pub fn select_github_check(&mut self, run_id: u64, cx: &mut Context<Self>) {
        let preferred_job = self.github.pulse.pending_job_id.take();
        let Some(check) = self
            .github
            .pulse
            .snapshot
            .as_ref()
            .and_then(|snap| snap.checks.iter().find(|check| check.id == run_id))
            .cloned()
        else {
            return;
        };
        self.github.pulse.selected = Some(run_id);
        self.github.pulse.user_selected_run = true;
        self.github.pulse.selected_job = preferred_job;
        self.github.pulse.steps_collapsed = false;
        self.github.pulse.detail_fault = None;
        self.github.pulse.detail_loading = false;
        self.github.pulse.detail_fetched_at = None;
        self.github.pulse.job_log = None;
        self.github.pulse.detail_generation = self.github.pulse.detail_generation.wrapping_add(1);
        self.github.pulse.job_log_generation = self.github.pulse.job_log_generation.wrapping_add(1);

        // SWR: 命中本地缓存时 0ms 秒出，已终态且状态一致的 Run 跳过网络请求。
        if let Some(cached) = self.github.pulse.cache.get_detail(run_id).cloned() {
            let exact_completed = !is_active_check(&check)
                && cached.status == check.status
                && cached.conclusion == check.conclusion;
            self.github.pulse.detail = Some(cached);
            if let Some(job) = self.github.pulse.reconcile_job_selection()
                && !job.is_active()
            {
                self.start_job_log_fetch(job.id, cx);
            }
            if !exact_completed {
                self.start_detail_fetch(cx);
            }
        } else {
            self.github.pulse.detail = None;
            self.start_detail_fetch(cx);
        }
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

    pub fn sync_github_pulse(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.github
                .live_tail
                .save_and_stop(&mut self.github.pulse.cache);
        }
        if workspace_dir(self).is_none() {
            self.github.pulse_poll = None;
            return;
        }
        if self.github.auth_status.is_none() {
            self.check_github_auth(false, cx);
        }
        self.ensure_pulse_fetch(cx);
        if active {
            self.sync_github_live_tail(cx);
        }
        if self.github.pulse_poll.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        self.github.pulse_poll = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(PULSE_TICK).await;
                let keep = weak
                    .update(cx, |store, cx| {
                        if workspace_dir(store).is_none() {
                            store.github.pulse_poll = None;
                            store
                                .github
                                .live_tail
                                .save_and_stop(&mut store.github.pulse.cache);
                            return false;
                        }
                        if !store.github.is_surface_open() && store.github.live_tail.active {
                            store
                                .github
                                .live_tail
                                .save_and_stop(&mut store.github.pulse.cache);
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
        self.ensure_pulse_fetch_with(self.github.is_surface_open(), cx);
    }

    fn ensure_pulse_fetch_with(&mut self, surface_open: bool, cx: &mut Context<Self>) {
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
        if self.github.pulse.fetching
            || !self
                .github
                .pulse
                .is_due(surface_open, self.github.live_tail.alive_connected)
        {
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
                        let had_fault = store.github.pulse.fault.is_some();
                        let changed = store.github.pulse.snapshot.as_ref() != Some(&snap);
                        store.github.pulse.fault = None;
                        store.github.pulse.fetched_at = Some(Instant::now());
                        if changed {
                            store.github.pulse.snapshot = Some(snap);
                            store.github.pulse.reconcile_selection();
                        }
                        store.maybe_start_detail(cx);
                        store.sync_github_live_tail(cx);
                        if changed || had_fault {
                            cx.notify();
                        }
                    }
                    Err(fault) => {
                        store.github.pulse.fault = Some(fault);
                        store.github.pulse.fetched_at = Some(Instant::now());
                        cx.notify();
                    }
                }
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
        let Some(check) = self
            .github
            .pulse
            .snapshot
            .as_ref()
            .and_then(|snap| snap.checks.iter().find(|check| check.id == id))
            .cloned()
        else {
            return;
        };
        if !should_refresh_detail(
            self.github.is_surface_open(),
            &check,
            self.github.pulse.detail.as_ref(),
            self.github.pulse.detail_fetched_at,
            Instant::now(),
        ) {
            return;
        }
        if self
            .github
            .pulse
            .detail
            .as_ref()
            .is_none_or(|d| d.run_id != id)
            && let Some(cached) = self.github.pulse.cache.get_detail(id).cloned()
        {
            self.github.pulse.detail = Some(cached);
            let _ = self.github.pulse.reconcile_job_selection();
        }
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
                        let detail = RunDetail {
                            run_id: id,
                            status: check.status,
                            conclusion: check.conclusion,
                            jobs: body.jobs,
                            failed_step: body.failed_step,
                        };
                        let had_fault = store.github.pulse.detail_fault.is_some();
                        let changed = store.github.pulse.detail.as_ref() != Some(&detail);
                        store.github.pulse.detail_fetched_at = Some(Instant::now());
                        store.github.pulse.cache.insert_detail(detail.clone());
                        store.github.pulse.detail_fault = None;
                        if changed {
                            store.github.pulse.detail = Some(detail);
                            let picked = store.github.pulse.reconcile_job_selection();
                            if let Some(log_job_id) = body.log_job_id {
                                if let Some(text) = body.log_tail.clone() {
                                    store.github.pulse.cache.insert_job_log(
                                        log_job_id,
                                        CachedJobLog {
                                            text,
                                            truncated: body.log_truncated,
                                        },
                                    );
                                }
                                if store.github.pulse.selected_job == Some(log_job_id) {
                                    store.github.pulse.job_log = Some(JobLogState {
                                        job_id: log_job_id,
                                        text: body.log_tail,
                                        truncated: body.log_truncated,
                                        loading: false,
                                        fault: None,
                                    });
                                }
                            } else if let Some(job) = picked
                                && !job.is_active()
                            {
                                // 正在实时尾随的 Job 刚结束时，先用已有实时日志无缝托底，后台拉完整静态日志后就地替换。
                                if store.github.live_tail.job_id == Some(job.id)
                                    && !store.github.live_tail.lines.is_empty()
                                    && store
                                        .github
                                        .pulse
                                        .job_log
                                        .as_ref()
                                        .is_none_or(|l| l.job_id != job.id || l.text.is_none())
                                {
                                    store.github.pulse.job_log = Some(JobLogState {
                                        job_id: job.id,
                                        text: Some(store.github.live_tail.joined_text()),
                                        truncated: false,
                                        loading: false,
                                        fault: None,
                                    });
                                }
                                store.start_job_log_fetch(job.id, cx);
                            }
                            store.sync_github_live_tail(cx);
                        }
                        if changed || had_fault {
                            cx.notify();
                        }
                    }
                    Err(fault) => {
                        store.github.pulse.detail_fetched_at = Some(Instant::now());
                        if store.github.pulse.detail.is_none() {
                            store.github.pulse.detail_fault = Some(fault.message());
                        }
                        cx.notify();
                    }
                }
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
            .is_some_and(|log| log.job_id == job_id && log.loading)
        {
            return;
        }
        // 已完成 Job 的日志永不变更，命中本地 LRU 缓存即 0ms 秒开。
        if let Some(cached) = self.github.pulse.cache.get_job_log(job_id).cloned() {
            self.github.pulse.job_log = Some(JobLogState {
                job_id,
                text: Some(cached.text),
                truncated: cached.truncated,
                loading: false,
                fault: None,
            });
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
        // 如果已有托底日志（例如刚从实时流切换过来），保留旧文本不闪白屏，后台拉回完整日志后就地替换。
        let keep_existing = self
            .github
            .pulse
            .job_log
            .as_ref()
            .is_some_and(|log| log.job_id == job_id && log.text.is_some());
        if !keep_existing {
            self.github.pulse.job_log = Some(JobLogState {
                job_id,
                text: None,
                truncated: false,
                loading: true,
                fault: None,
            });
        }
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
                        store.github.pulse.cache.insert_job_log(
                            job_id,
                            CachedJobLog {
                                text: text.clone(),
                                truncated,
                            },
                        );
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
    let slug = resolve_origin_slug(cwd, cx)
        .await
        .map_err(|err| match err {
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
                    .list_workflow_runs(&slug, None, Some(commit), MAX_RUNS as u8)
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
