//! GitHub 脉搏数据的纯映射、排序与默认聚焦选择逻辑（无 UI/异步耦合）。

use qaqh_github::types::{
    JobSummary, PullState, PullSummary, ReviewDecision as SharedReview, RunConclusion, RunStatus,
    WorkflowRunSummary,
};

use super::pulse::{CheckPulse, JobPulse, MAX_RUNS, PullPulse, ReviewDecision, StepPulse};
use super::types::{ActionConclusion, ActionRunStatus};

pub(crate) fn clip_log(raw: &str, max_lines: usize) -> (String, bool) {
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() <= max_lines {
        return (lines.join("\n"), false);
    }
    let start = lines.len() - max_lines;
    (lines[start..].join("\n"), true)
}

pub(crate) fn pick_default_job(jobs: &[JobPulse]) -> Option<&JobPulse> {
    jobs.iter()
        .find(|j| j.status == ActionRunStatus::InProgress)
        .or_else(|| jobs.iter().find(|j| j.status == ActionRunStatus::Queued))
        .or_else(|| jobs.iter().find(|j| is_bad(j.conclusion)))
        .or_else(|| jobs.first())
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
                number: s.number,
                name: s.name,
                status: map_status(s.status),
                conclusion: s.conclusion.map(map_conclusion),
                started_at: s.started_at,
                completed_at: s.completed_at,
            })
            .collect(),
    }
}

pub(crate) fn map_status(status: RunStatus) -> ActionRunStatus {
    match status {
        RunStatus::Queued | RunStatus::Waiting | RunStatus::Pending | RunStatus::Requested => {
            ActionRunStatus::Queued
        }
        RunStatus::InProgress => ActionRunStatus::InProgress,
        RunStatus::Completed => ActionRunStatus::Completed,
        RunStatus::Unknown => ActionRunStatus::Other,
    }
}

pub(crate) fn map_conclusion(conclusion: RunConclusion) -> ActionConclusion {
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

pub(crate) fn sort_checks(checks: &mut [CheckPulse]) {
    checks.sort_by_key(check_rank);
}

pub(crate) fn sort_jobs(jobs: &mut [JobPulse]) {
    jobs.sort_by_key(job_rank);
}

fn job_rank(job: &JobPulse) -> u8 {
    match (job.status, job.conclusion) {
        (ActionRunStatus::InProgress, _) => 0,
        (
            ActionRunStatus::Completed,
            Some(
                ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired,
            ),
        ) => 1,
        (ActionRunStatus::Queued, _) => 2,
        (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => 4,
        _ => 3,
    }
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

pub(crate) fn is_bad(conclusion: Option<ActionConclusion>) -> bool {
    matches!(
        conclusion,
        Some(
            ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired
        )
    )
}

pub(crate) fn step_duration_secs(step: &StepPulse, now_unix_secs: i64) -> Option<u64> {
    let start = step.started_at.as_deref()?;
    if let Some(end) = step.completed_at.as_deref() {
        return super::parser::parse_rfc3339_duration_secs(start, end);
    }
    if step.status == ActionRunStatus::InProgress {
        let s = super::parser::parse_rfc3339_utc_secs(start)?;
        return (now_unix_secs >= s).then_some((now_unix_secs - s) as u64);
    }
    None
}
