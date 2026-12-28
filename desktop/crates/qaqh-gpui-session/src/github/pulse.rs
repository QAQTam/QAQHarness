//! 当前工作树在 GitHub 上的只读脉搏：仓库、这条分支的一个 PR、这条 SHA 的检查。
//! 不扫聊天记录，不写远端。`gh` 在工作区目录里解析 origin。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::{AsyncApp, Context};
use serde_json::Value;

use crate::code_panel::DrawerTab;
use crate::store::SessionStore;

use super::parser::parse_rfc3339_duration_secs;
use super::runner::{GH_JSON_MAX_BYTES, GH_LOG_TAIL_BYTES, GhCapture, GhExecError, gh_exec};
use super::types::{ActionConclusion, ActionRunStatus, run_badge};

const PULSE_TICK: Duration = Duration::from_secs(1);
const TTL_ACTIVE: Duration = Duration::from_secs(15);
const TTL_OPEN_PR: Duration = Duration::from_secs(45);
const TTL_QUIET: Duration = Duration::from_secs(300);
const TTL_FAULT: Duration = Duration::from_secs(15);
pub(crate) const LOG_TAIL_LINES: usize = 80;
const MAX_RUNS: usize = 12;
const MAX_JOBS: usize = 40;
const MAX_STEPS: usize = 80;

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
    MissingTool,
    Failed(String),
}

impl PulseFault {
    pub fn message(&self) -> String {
        match self {
            Self::NoWorkspace => "没有工作区目录".into(),
            Self::Git(msg) | Self::NotGitHub(msg) | Self::Failed(msg) => msg.clone(),
            Self::MissingTool => "未检测到 gh CLI".into(),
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
    !raw.is_empty()
        && raw.len() <= 250
        && !raw.starts_with('-')
        && !raw.contains("..")
        && !raw.contains([' ', '\t', '\\'])
        && raw.chars().all(|ch| !ch.is_control())
}

pub(crate) fn git_sha_ok(raw: &str) -> bool {
    (7..=64).contains(&raw.len()) && raw.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn classify_gh_failure(stderr: &str) -> PulseFault {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("not a git repository") {
        PulseFault::Git("当前目录不是 Git 仓库".into())
    } else if lower.contains("none of the git remotes") || lower.contains("no git remotes found") {
        PulseFault::NotGitHub("此工作区远端不是 GitHub".into())
    } else {
        let line = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("gh 失败");
        PulseFault::Failed(line.chars().take(240).collect())
    }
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
        cx.notify();
    }

    pub(crate) fn sync_github_pulse(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.github.pulse_poll = None;
            return;
        }
        self.ensure_pulse_fetch(cx);
        if self.github.pulse_poll.is_some() {
            return;
        }
        let weak = cx.weak_entity();
        self.github.pulse_poll = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(PULSE_TICK).await;
                let keep = weak
                    .update(cx, |store, cx| {
                        let still =
                            store.code_panel.is_open() && store.code_panel.tab == DrawerTab::GitHub;
                        if !still {
                            store.github.pulse_poll = None;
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
            self.github.pulse.generation = self.github.pulse.generation.wrapping_add(1);
            self.github.pulse.fetching = false;
        }
        self.maybe_start_detail(cx);
        if self.github.pulse.fetching || !self.github.pulse.is_due() {
            return;
        }
        if !matches!(
            self.github.auth_status,
            Some(super::runner::GhAuthStatus::Ready)
        ) {
            if matches!(
                self.github.auth_status,
                Some(super::runner::GhAuthStatus::MissingTool)
            ) {
                self.github.pulse.note_blocked(PulseFault::MissingTool);
            } else if self.github.auth_status.is_none() {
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
                    }
                    Err(PulseFault::MissingTool) => {
                        store.github.auth_status = Some(super::runner::GhAuthStatus::MissingTool);
                        store.github.pulse.note_blocked(PulseFault::MissingTool);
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
        let Some(cwd) = self.github.pulse.key.as_ref().map(|key| key.cwd.clone()) else {
            return;
        };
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
        if self.github.pulse.detail_loading {
            return;
        }
        self.github.pulse.detail_loading = true;
        self.github.pulse.detail_generation = self.github.pulse.detail_generation.wrapping_add(1);
        let generation = self.github.pulse.detail_generation;
        let fetch_log = needs_log(&check);
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = load_detail(&cwd, id, fetch_log, &cx).await;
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
    let repo_bytes = gh_json(&["repo", "view", "--json", "nameWithOwner,url"], cwd, cx).await?;
    let repo_value = parse_json(&repo_bytes)?;
    let repo = parse_repo(&repo_value)?;
    let pull = match &branch {
        Some(name) => {
            let bytes = gh_json(
                &[
                    "pr",
                    "list",
                    "--head",
                    name,
                    "--state",
                    "open",
                    "--limit",
                    "1",
                    "--json",
                    "number,title,isDraft,headRefName,baseRefName,url,reviewDecision",
                ],
                cwd,
                cx,
            )
            .await?;
            parse_pulls(&parse_json(&bytes)?)?
        }
        None => None,
    };
    let checks = match &sha {
        Some(commit) => {
            let bytes = gh_json(
                &[
                    "run",
                    "list",
                    "--commit",
                    commit,
                    "--limit",
                    "12",
                    "--json",
                    "databaseId,workflowName,status,conclusion,url,startedAt,updatedAt",
                ],
                cwd,
                cx,
            )
            .await?;
            parse_checks(&parse_json(&bytes)?)?
        }
        None => Vec::new(),
    };
    Ok(PulseSnapshot {
        repo,
        detached,
        branch,
        head_sha: sha,
        pull,
        checks,
    })
}

async fn load_detail(
    cwd: &Path,
    run_id: u64,
    fetch_log: bool,
    cx: &AsyncApp,
) -> Result<DetailBody, PulseFault> {
    let id = run_id.to_string();
    let bytes = gh_json(&["run", "view", &id, "--json", "jobs"], cwd, cx).await?;
    let mut jobs = parse_jobs(&parse_json(&bytes)?)?;
    sort_jobs(&mut jobs);
    let failed_step = first_failed_step(&jobs);
    let (log_tail, log_truncated) = if fetch_log {
        let output = gh_exec(
            &["run", "view", &id, "--log-failed"],
            cwd,
            GhCapture::Tail {
                max_bytes: GH_LOG_TAIL_BYTES,
            },
            cx,
        )
        .await
        .map_err(exec_fault)?;
        let text = std::str::from_utf8(&output.bytes)
            .map_err(|_| PulseFault::Failed("日志不是 UTF-8".into()))?;
        let (clipped, line_truncated) = clip_log(text, LOG_TAIL_LINES);
        (Some(clipped), output.truncated || line_truncated)
    } else {
        (None, false)
    };
    Ok(DetailBody {
        jobs,
        failed_step,
        log_tail,
        log_truncated,
    })
}

async fn gh_json(args: &[&str], cwd: &Path, cx: &AsyncApp) -> Result<Vec<u8>, PulseFault> {
    let output = gh_exec(
        args,
        cwd,
        GhCapture::Exact {
            max_bytes: GH_JSON_MAX_BYTES,
        },
        cx,
    )
    .await
    .map_err(exec_fault)?;
    Ok(output.bytes)
}

fn exec_fault(err: GhExecError) -> PulseFault {
    match err {
        GhExecError::MissingTool => PulseFault::MissingTool,
        GhExecError::Failed(text) => classify_gh_failure(&text),
    }
}

fn parse_json(bytes: &[u8]) -> Result<Value, PulseFault> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| PulseFault::Failed("gh 输出不是 UTF-8".into()))?;
    serde_json::from_str(text).map_err(|_| PulseFault::Failed("gh 输出不是 JSON".into()))
}

fn parse_repo(value: &Value) -> Result<RepoPulse, PulseFault> {
    let name = required_text(value, "nameWithOwner", 200)?;
    if !name_with_owner_ok(&name) {
        return Err(PulseFault::Failed("nameWithOwner".into()));
    }
    let url = github_https(&required_text(value, "url", 500)?)?;
    Ok(RepoPulse {
        name_with_owner: name,
        url,
    })
}

fn parse_pulls(value: &Value) -> Result<Option<PullPulse>, PulseFault> {
    let items = value
        .as_array()
        .ok_or_else(|| PulseFault::Failed("PR 列表不是数组".into()))?;
    if items.len() > 1 {
        return Err(PulseFault::Failed("PR 列表超过 1 条".into()));
    }
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let number = item
        .get("number")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| PulseFault::Failed("number".into()))?;
    let title = required_text(item, "title", 500)?;
    let is_draft = item
        .get("isDraft")
        .and_then(Value::as_bool)
        .ok_or_else(|| PulseFault::Failed("isDraft".into()))?;
    let head = required_text(item, "headRefName", 250)?;
    let base = required_text(item, "baseRefName", 250)?;
    if !git_branch_ok(&head) || !git_branch_ok(&base) {
        return Err(PulseFault::Failed("PR 分支名无法显示".into()));
    }
    let url = github_https(&required_text(item, "url", 500)?)?;
    let review = match item.get("reviewDecision") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) if raw.is_empty() => None,
        Some(Value::String(raw)) => Some(parse_review(raw)?),
        Some(_) => return Err(PulseFault::Failed("reviewDecision".into())),
    };
    Ok(Some(PullPulse {
        number,
        title,
        is_draft,
        head,
        base,
        url,
        review,
    }))
}

fn parse_checks(value: &Value) -> Result<Vec<CheckPulse>, PulseFault> {
    let items = value
        .as_array()
        .ok_or_else(|| PulseFault::Failed("检查列表不是数组".into()))?;
    if items.len() > MAX_RUNS {
        return Err(PulseFault::Failed("检查列表超过上限".into()));
    }
    let mut checks = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .get("databaseId")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .ok_or_else(|| PulseFault::Failed("databaseId".into()))?;
        let name = required_text(item, "workflowName", 200)?;
        let status = parse_status(required_text(item, "status", 40)?.as_str())?;
        let conclusion = optional_conclusion(item)?;
        let url = github_https(&required_text(item, "url", 500)?)?;
        let duration_secs = match (
            item.get("startedAt").and_then(Value::as_str),
            item.get("updatedAt").and_then(Value::as_str),
        ) {
            (Some(start), Some(end)) => parse_rfc3339_duration_secs(start, end),
            _ => None,
        };
        checks.push(CheckPulse {
            id,
            name,
            status,
            conclusion,
            url,
            duration_secs,
        });
    }
    sort_checks(&mut checks);
    Ok(checks)
}

fn parse_jobs(value: &Value) -> Result<Vec<JobPulse>, PulseFault> {
    let items = value
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or_else(|| PulseFault::Failed("jobs".into()))?;
    if items.len() > MAX_JOBS {
        return Err(PulseFault::Failed("job 列表超过上限".into()));
    }
    let mut jobs = Vec::with_capacity(items.len());
    for item in items {
        let name = required_text(item, "name", 200)?;
        let status = parse_status(required_text(item, "status", 40)?.as_str())?;
        let conclusion = optional_conclusion(item)?;
        let steps_value = match item.get("steps") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(steps)) => steps.as_slice(),
            Some(_) => return Err(PulseFault::Failed("steps".into())),
        };
        if steps_value.len() > MAX_STEPS {
            return Err(PulseFault::Failed("步骤列表超过上限".into()));
        }
        let mut steps = Vec::with_capacity(steps_value.len());
        for step in steps_value {
            steps.push(StepPulse {
                name: required_text(step, "name", 200)?,
                conclusion: optional_conclusion(step)?,
            });
        }
        jobs.push(JobPulse {
            name,
            status,
            conclusion,
            steps,
        });
    }
    Ok(jobs)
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

fn first_failed_step(jobs: &[JobPulse]) -> Option<String> {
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

fn parse_review(raw: &str) -> Result<ReviewDecision, PulseFault> {
    match raw {
        "APPROVED" => Ok(ReviewDecision::Approved),
        "CHANGES_REQUESTED" => Ok(ReviewDecision::ChangesRequested),
        "REVIEW_REQUIRED" => Ok(ReviewDecision::ReviewRequired),
        other if review_token_ok(other) => Ok(ReviewDecision::Other(other.to_owned())),
        _ => Err(PulseFault::Failed("reviewDecision".into())),
    }
}

fn review_token_ok(raw: &str) -> bool {
    (1..=32).contains(&raw.len())
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
}

fn parse_status(raw: &str) -> Result<ActionRunStatus, PulseFault> {
    Ok(match raw {
        "queued" | "waiting" | "pending" | "requested" => ActionRunStatus::Queued,
        "in_progress" => ActionRunStatus::InProgress,
        "completed" => ActionRunStatus::Completed,
        other if token_ok(other) => ActionRunStatus::Other,
        _ => return Err(PulseFault::Failed("status".into())),
    })
}

fn optional_conclusion(value: &Value) -> Result<Option<ActionConclusion>, PulseFault> {
    match value.get("conclusion") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) if raw.is_empty() => Ok(None),
        Some(Value::String(raw)) => Ok(Some(parse_conclusion(raw)?)),
        Some(_) => Err(PulseFault::Failed("conclusion".into())),
    }
}

fn parse_conclusion(raw: &str) -> Result<ActionConclusion, PulseFault> {
    Ok(match raw {
        "success" => ActionConclusion::Success,
        "failure" | "startup_failure" => ActionConclusion::Failure,
        "cancelled" => ActionConclusion::Cancelled,
        "skipped" => ActionConclusion::Skipped,
        "timed_out" => ActionConclusion::TimedOut,
        "action_required" => ActionConclusion::ActionRequired,
        "neutral" => ActionConclusion::Neutral,
        "stale" => ActionConclusion::Other,
        other if token_ok(other) => ActionConclusion::Other,
        _ => return Err(PulseFault::Failed("conclusion".into())),
    })
}

fn token_ok(raw: &str) -> bool {
    (1..=40).contains(&raw.len())
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

fn required_text(value: &Value, key: &str, max_chars: usize) -> Result<String, PulseFault> {
    let text = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| PulseFault::Failed(key.into()))?;
    if text.is_empty() || text.chars().count() > max_chars || text.chars().any(|ch| ch.is_control())
    {
        return Err(PulseFault::Failed(key.into()));
    }
    Ok(text.to_owned())
}

fn name_with_owner_ok(raw: &str) -> bool {
    let mut parts = raw.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    parts.next().is_none()
        && !owner.is_empty()
        && !repo.is_empty()
        && !owner.contains("..")
        && !repo.contains("..")
        && !owner.contains([' ', '.'])
        && owner
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        && repo
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn github_https(raw: &str) -> Result<String, PulseFault> {
    let host_ok =
        raw.starts_with("https://github.com/") || raw.starts_with("https://www.github.com/");
    if !host_ok || raw.len() > 500 || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(PulseFault::Failed("url".into()));
    }
    Ok(raw.to_owned())
}

#[cfg(test)]
#[path = "pulse_tests.rs"]
mod tests;
