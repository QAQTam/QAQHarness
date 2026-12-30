//! GitHub URL 严格校验与 REST JSON 载荷解析。
//! owner/repo/sha/tag 均拒绝路径穿越与控制字符，避免悬停零点击触发异常 `gh api` 路径。

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::Value;

use super::types::{
    ActionConclusion, ActionRunMeta, ActionRunStatus, CommitMeta, GitHubCardData, GitHubKind,
    GitHubRef, GitHubTarget, IssueStateReason, PullIssueMeta, PullIssueState, ReleaseMeta,
};

const SUMMARY_MAX_CHARS: usize = 220;
const SUMMARY_MAX_LINES: usize = 4;
const MAX_LABELS: usize = 3;

const TAG_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'/')
    .add(b'\\')
    .add(b'?')
    .add(b'#')
    .add(b'%')
    .add(b':')
    .add(b'@')
    .add(b'[')
    .add(b']')
    .add(b'&')
    .add(b'=')
    .add(b'+');

pub fn encode_tag_segment(tag: &str) -> String {
    utf8_percent_encode(tag, TAG_ENCODE_SET).to_string()
}

pub fn parse_url(raw: &str) -> Option<GitHubRef> {
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let without_query = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut parts = without_query.split('/');
    let host = parts.next()?.to_ascii_lowercase();
    if host != "github.com" && host != "www.github.com" {
        return None;
    }
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if !is_valid_owner_or_repo(owner) || !is_valid_owner_or_repo(repo) {
        return None;
    }
    let section = parts.next()?.trim();
    let (kind, target) = match section {
        "pull" => {
            let num: u64 = parts.next()?.trim().parse().ok().filter(|&n| n > 0)?;
            (GitHubKind::Pull, GitHubTarget::Number(num))
        }
        "issues" => {
            let num: u64 = parts.next()?.trim().parse().ok().filter(|&n| n > 0)?;
            (GitHubKind::Issue, GitHubTarget::Number(num))
        }
        "actions" => {
            if parts.next()?.trim() != "runs" {
                return None;
            }
            let run_id: u64 = parts.next()?.trim().parse().ok().filter(|&n| n > 0)?;
            let job_id = match parts.next().map(str::trim) {
                Some("job") => parts
                    .next()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .filter(|&n| n > 0),
                _ => None,
            };
            (
                GitHubKind::ActionRun,
                GitHubTarget::ActionRun { run_id, job_id },
            )
        }
        "commit" => {
            let sha = parts.next()?.trim();
            if !is_valid_sha(sha) {
                return None;
            }
            (GitHubKind::Commit, GitHubTarget::Commit(sha.to_owned()))
        }
        "releases" => {
            if parts.next()?.trim() != "tag" {
                return None;
            }
            let tag = parts.next()?.trim();
            if !is_valid_release_tag(tag) {
                return None;
            }
            (
                GitHubKind::Release,
                GitHubTarget::ReleaseTag(tag.to_owned()),
            )
        }
        _ => return None,
    };

    Some(GitHubRef {
        kind,
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        target,
        url: raw.to_owned(),
    })
}

fn is_valid_owner_or_repo(segment: &str) -> bool {
    if segment.is_empty() || segment.len() > 100 || segment == "." || segment == ".." {
        return false;
    }
    segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_sha(segment: &str) -> bool {
    (7..=64).contains(&segment.len()) && segment.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_release_tag(segment: &str) -> bool {
    if segment.is_empty()
        || segment.len() > 128
        || segment == "."
        || segment == ".."
        || segment.contains("..")
        || segment.contains('%')
    {
        return false;
    }
    segment
        .chars()
        .all(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '/' | '\\' | '?' | '#'))
}

pub fn parse_payload(reference: &GitHubRef, value: &Value) -> Result<GitHubCardData, ()> {
    match reference.kind {
        GitHubKind::Pull | GitHubKind::Issue => {
            parse_pull_or_issue(reference, value).map(GitHubCardData::PullOrIssue)
        }
        GitHubKind::ActionRun => parse_action_run(reference, value).map(GitHubCardData::ActionRun),
        GitHubKind::Commit => parse_commit(reference, value).map(GitHubCardData::Commit),
        GitHubKind::Release => parse_release(reference, value).map(GitHubCardData::Release),
    }
}

fn non_empty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_pull_or_issue(reference: &GitHubRef, value: &Value) -> Result<PullIssueMeta, ()> {
    let title = non_empty_str(value, "title").ok_or(())?.to_owned();
    let state = if value.get("merged").and_then(Value::as_bool) == Some(true) {
        PullIssueState::Merged
    } else if value.get("state").and_then(Value::as_str) == Some("closed") {
        PullIssueState::Closed
    } else if value.get("draft").and_then(Value::as_bool) == Some(true) {
        PullIssueState::Draft
    } else {
        PullIssueState::Open
    };

    let state_reason = match (
        reference.kind,
        state,
        value.get("state_reason").and_then(Value::as_str),
    ) {
        (GitHubKind::Issue, PullIssueState::Closed, Some("completed")) => {
            Some(IssueStateReason::Completed)
        }
        (GitHubKind::Issue, PullIssueState::Closed, Some("not_planned")) => {
            Some(IssueStateReason::NotPlanned)
        }
        (GitHubKind::Issue, PullIssueState::Closed, Some("duplicate")) => {
            Some(IssueStateReason::Duplicate)
        }
        (GitHubKind::Issue, PullIssueState::Open, Some("reopened")) => {
            Some(IssueStateReason::Reopened)
        }
        _ => None,
    };

    let branch = match (
        value.get("head").and_then(|h| non_empty_str(h, "ref")),
        value.get("base").and_then(|b| non_empty_str(b, "ref")),
    ) {
        (Some(head), Some(base)) => Some((head.to_owned(), base.to_owned())),
        _ => None,
    };

    let author = value
        .get("user")
        .and_then(|u| non_empty_str(u, "login"))
        .map(str::to_owned);

    let labels = value
        .get("labels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| non_empty_str(item, "name").map(str::to_owned))
                .take(MAX_LABELS)
                .collect()
        })
        .unwrap_or_default();

    let comments = value.get("comments").and_then(Value::as_u64);
    let summary = value
        .get("body")
        .and_then(Value::as_str)
        .and_then(summarize_body);

    Ok(PullIssueMeta {
        reference: reference.clone(),
        state,
        state_reason,
        title,
        branch,
        author,
        labels,
        comments,
        summary,
    })
}

fn parse_action_status(raw: Option<&str>) -> ActionRunStatus {
    match raw {
        Some("queued") | Some("waiting") | Some("pending") | Some("requested") => {
            ActionRunStatus::Queued
        }
        Some("in_progress") => ActionRunStatus::InProgress,
        Some("completed") => ActionRunStatus::Completed,
        _ => ActionRunStatus::Other,
    }
}

fn parse_action_conclusion(raw: Option<&str>) -> Option<ActionConclusion> {
    raw.map(|s| match s {
        "success" => ActionConclusion::Success,
        "failure" | "startup_failure" => ActionConclusion::Failure,
        "cancelled" => ActionConclusion::Cancelled,
        "skipped" => ActionConclusion::Skipped,
        "timed_out" => ActionConclusion::TimedOut,
        "action_required" => ActionConclusion::ActionRequired,
        "neutral" | "stale" => ActionConclusion::Neutral,
        _ => ActionConclusion::Other,
    })
}

fn parse_action_run(reference: &GitHubRef, value: &Value) -> Result<ActionRunMeta, ()> {
    let workflow_name = non_empty_str(value, "name")
        .unwrap_or("Workflow")
        .to_owned();
    let display_title = non_empty_str(value, "display_title")
        .unwrap_or(&workflow_name)
        .to_owned();
    let run_number = value.get("run_number").and_then(Value::as_u64);
    let status = parse_action_status(value.get("status").and_then(Value::as_str));
    let conclusion = parse_action_conclusion(value.get("conclusion").and_then(Value::as_str));
    let branch = non_empty_str(value, "head_branch").map(str::to_owned);
    let head_sha_short = non_empty_str(value, "head_sha").map(|s| s.chars().take(7).collect());
    let event = non_empty_str(value, "event").map(str::to_owned);
    let actor = value
        .get("actor")
        .and_then(|a| non_empty_str(a, "login"))
        .map(str::to_owned);
    let duration_secs = match (
        non_empty_str(value, "run_started_at"),
        non_empty_str(value, "updated_at"),
    ) {
        (Some(start), Some(end)) if status == ActionRunStatus::Completed => {
            parse_rfc3339_duration_secs(start, end)
        }
        _ => None,
    };

    Ok(ActionRunMeta {
        reference: reference.clone(),
        workflow_name,
        display_title,
        run_number,
        status,
        conclusion,
        branch,
        head_sha_short,
        event,
        actor,
        duration_secs,
        job_name: None,
        failed_step: None,
    })
}

pub fn merge_job_payload(meta: &mut ActionRunMeta, value: &Value) {
    if let Some(name) = non_empty_str(value, "name") {
        meta.job_name = Some(name.to_owned());
    }
    let job_status = parse_action_status(value.get("status").and_then(Value::as_str));
    if job_status != ActionRunStatus::Other {
        meta.status = job_status;
    }
    if let Some(conclusion) =
        parse_action_conclusion(value.get("conclusion").and_then(Value::as_str))
    {
        meta.conclusion = Some(conclusion);
    } else if meta.status != ActionRunStatus::Completed {
        meta.conclusion = None;
    }
    if let (Some(start), Some(end)) = (
        non_empty_str(value, "started_at"),
        non_empty_str(value, "completed_at"),
    ) {
        meta.duration_secs = parse_rfc3339_duration_secs(start, end);
    }
    if let Some(steps) = value.get("steps").and_then(Value::as_array) {
        let failed = steps.iter().find(|step| {
            matches!(
                step.get("conclusion").and_then(Value::as_str),
                Some("failure" | "timed_out" | "cancelled")
            )
        });
        if let Some(name) = failed.and_then(|s| non_empty_str(s, "name")) {
            meta.failed_step = Some(name.to_owned());
        }
    }
}

fn parse_commit(reference: &GitHubRef, value: &Value) -> Result<CommitMeta, ()> {
    let commit = value.get("commit").ok_or(())?;
    let raw_msg = non_empty_str(commit, "message").ok_or(())?;
    let subject = raw_msg.lines().next().unwrap_or(raw_msg).trim().to_owned();
    let short_sha = non_empty_str(value, "sha")
        .or(match &reference.target {
            GitHubTarget::Commit(sha) => Some(sha.as_str()),
            _ => None,
        })
        .ok_or(())?
        .chars()
        .take(7)
        .collect();
    let author = value
        .get("author")
        .and_then(|a| non_empty_str(a, "login"))
        .or_else(|| commit.get("author").and_then(|a| non_empty_str(a, "name")))
        .map(str::to_owned);
    let committed_at = commit
        .get("author")
        .and_then(|a| non_empty_str(a, "date"))
        .map(format_short_date);
    let stats = value.get("stats");
    let additions = stats
        .and_then(|s| s.get("additions"))
        .and_then(Value::as_u64);
    let deletions = stats
        .and_then(|s| s.get("deletions"))
        .and_then(Value::as_u64);
    let files_changed = value.get("files").and_then(Value::as_array).map(Vec::len);

    Ok(CommitMeta {
        reference: reference.clone(),
        short_sha,
        subject,
        author,
        committed_at,
        additions,
        deletions,
        files_changed,
    })
}

fn parse_release(reference: &GitHubRef, value: &Value) -> Result<ReleaseMeta, ()> {
    let tag_name = non_empty_str(value, "tag_name")
        .or(match &reference.target {
            GitHubTarget::ReleaseTag(tag) => Some(tag.as_str()),
            _ => None,
        })
        .ok_or(())?
        .to_owned();
    let title = non_empty_str(value, "name").unwrap_or(&tag_name).to_owned();
    let is_draft = value.get("draft").and_then(Value::as_bool) == Some(true);
    let is_prerelease = value.get("prerelease").and_then(Value::as_bool) == Some(true);
    let author = value
        .get("author")
        .and_then(|a| non_empty_str(a, "login"))
        .map(str::to_owned);
    let published_at = non_empty_str(value, "published_at")
        .or_else(|| non_empty_str(value, "created_at"))
        .map(format_short_date);
    let summary = value
        .get("body")
        .and_then(Value::as_str)
        .and_then(summarize_body);

    Ok(ReleaseMeta {
        reference: reference.clone(),
        tag_name,
        title,
        is_draft,
        is_prerelease,
        author,
        published_at,
        summary,
    })
}

fn format_short_date(iso: &str) -> String {
    iso.get(..10).unwrap_or(iso).to_owned()
}

pub(crate) fn parse_rfc3339_utc_secs(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let time_main = time.split('.').next()?;
    let mut t = time_main.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    Some(days * 86_400 + hour * 3_600 + min * 60 + sec)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub(crate) fn parse_rfc3339_duration_secs(start: &str, end: &str) -> Option<u64> {
    let s = parse_rfc3339_utc_secs(start)?;
    let e = parse_rfc3339_utc_secs(end)?;
    (e >= s).then_some((e - s) as u64)
}

pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3_600, (secs % 3_600) / 60)
    }
}

fn summarize_body(body: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut total_chars = 0usize;
    let mut truncated = false;

    for raw in body.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }
        if lines.len() >= SUMMARY_MAX_LINES {
            truncated = true;
            break;
        }
        let remaining = SUMMARY_MAX_CHARS.saturating_sub(total_chars);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let char_count = trimmed.chars().count();
        if char_count > remaining {
            let cut: String = trimmed.chars().take(remaining).collect();
            lines.push(cut);
            truncated = true;
            break;
        }
        total_chars += char_count;
        lines.push(trimmed.to_owned());
    }

    if lines.is_empty() {
        return None;
    }
    let mut joined = lines.join("\n");
    if truncated {
        joined.push('…');
    }
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_github_urls_and_blocks_traversal() {
        let pr = parse_url("https://github.com/QAQTam/qaqh-backend/pull/47/files#diff-1").unwrap();
        assert_eq!(pr.kind, GitHubKind::Pull);
        assert_eq!(pr.short_label(), "qaqh-backend#47");

        let issue = parse_url("https://github.com/rust-lang/rust/issues/123").unwrap();
        assert_eq!(issue.kind, GitHubKind::Issue);

        let run = parse_url("https://github.com/QAQTam/QAQHarness/actions/runs/98765").unwrap();
        assert_eq!(run.kind, GitHubKind::ActionRun);
        assert_eq!(
            run.api_endpoint(),
            "repos/QAQTam/QAQHarness/actions/runs/98765"
        );
        assert!(run.job_api_endpoint().is_none());

        let job = parse_url("https://github.com/QAQTam/QAQHarness/actions/runs/98765/job/112233")
            .unwrap();
        assert_eq!(
            job.job_api_endpoint().as_deref(),
            Some("repos/QAQTam/QAQHarness/actions/jobs/112233")
        );

        let commit = parse_url("https://github.com/QAQTam/QAQHarness/commit/45200d1c9abc").unwrap();
        assert_eq!(commit.kind, GitHubKind::Commit);
        assert_eq!(commit.short_label(), "QAQHarness@45200d1");

        let rel = parse_url("https://github.com/QAQTam/QAQHarness/releases/tag/v27.4.0").unwrap();
        assert_eq!(rel.kind, GitHubKind::Release);
        assert_eq!(
            rel.api_endpoint(),
            "repos/QAQTam/QAQHarness/releases/tags/v27.4.0"
        );

        assert!(parse_url("https://github.com/../../admin/pull/1").is_none());
        assert!(parse_url("https://github.com/a%2fb/repo/pull/1").is_none());
        assert!(parse_url("https://github.com/QAQTam/repo/commit/not-hex!").is_none());
        assert!(parse_url("https://github.com/QAQTam/repo/releases/tag/v1..2").is_none());
        assert!(parse_url("https://example.com/a/b/pull/1").is_none());
    }

    #[test]
    fn parses_pr_issue_action_commit_and_release_payloads() {
        let pr = parse_url("https://github.com/QAQTam/qaqh-backend/pull/47").unwrap();
        let pr_json = serde_json::json!({
            "title": "[v4.6 P3-0] 修复问题",
            "state": "closed",
            "merged": true,
            "draft": false,
            "head": { "ref": "fix/p3" },
            "base": { "ref": "main" },
            "user": { "login": "QAQTam" },
            "labels": [{ "name": "bug" }, { "name": "ci" }, { "name": "p1" }, { "name": "extra" }],
            "comments": 3,
            "body": "\n## 改动摘要\n\n- 第一条\n"
        });
        let GitHubCardData::PullOrIssue(meta) = parse_payload(&pr, &pr_json).unwrap() else {
            panic!("expected PullOrIssue");
        };
        assert_eq!(meta.state, PullIssueState::Merged);
        assert_eq!(meta.labels, vec!["bug", "ci", "p1"]);
        assert_eq!(meta.comments, Some(3));
        assert_eq!(meta.branch, Some(("fix/p3".into(), "main".into())));

        let issue = parse_url("https://github.com/QAQTam/QAQHarness/issues/99").unwrap();
        let issue_json = serde_json::json!({
            "title": "旧方案不再计划",
            "state": "closed",
            "state_reason": "not_planned",
            "user": { "login": "alice" },
            "comments": 5
        });
        let GitHubCardData::PullOrIssue(im) = parse_payload(&issue, &issue_json).unwrap() else {
            panic!("expected PullOrIssue");
        };
        assert_eq!(im.state_reason, Some(IssueStateReason::NotPlanned));

        let run =
            parse_url("https://github.com/QAQTam/QAQHarness/actions/runs/98765/job/11").unwrap();
        let run_json = serde_json::json!({
            "name": "CI",
            "display_title": "feat: desktop UX",
            "run_number": 42,
            "status": "completed",
            "conclusion": "failure",
            "head_branch": "main",
            "head_sha": "45200d1c9abc",
            "event": "push",
            "actor": { "login": "QAQTam" },
            "run_started_at": "2026-12-23T10:00:00Z",
            "updated_at": "2026-12-23T10:02:15Z"
        });
        let GitHubCardData::ActionRun(mut am) = parse_payload(&run, &run_json).unwrap() else {
            panic!("expected ActionRun");
        };
        assert_eq!(am.duration_secs, Some(135));
        assert_eq!(am.badge_label(), "Failure");
        assert!(!am.is_active());
        merge_job_payload(
            &mut am,
            &serde_json::json!({
                "name": "test (ubuntu-latest)",
                "status": "completed",
                "conclusion": "failure",
                "started_at": "2026-12-23T10:00:10Z",
                "completed_at": "2026-12-23T10:01:40Z",
                "steps": [
                    { "name": "Build", "conclusion": "success" },
                    { "name": "Run tests", "conclusion": "failure" }
                ]
            }),
        );
        assert_eq!(am.job_name.as_deref(), Some("test (ubuntu-latest)"));
        assert_eq!(am.failed_step.as_deref(), Some("Run tests"));
        assert_eq!(am.duration_secs, Some(90));

        let commit = parse_url("https://github.com/QAQTam/QAQHarness/commit/45200d1c9abc").unwrap();
        let commit_json = serde_json::json!({
            "sha": "45200d1c9abcdef",
            "commit": {
                "message": "feat: add github cards\n\nmore detail",
                "author": { "name": "Dev", "date": "2026-12-23T12:00:00Z" }
            },
            "author": { "login": "QAQTam" },
            "stats": { "additions": 120, "deletions": 15 },
            "files": [{}, {}]
        });
        let GitHubCardData::Commit(cm) = parse_payload(&commit, &commit_json).unwrap() else {
            panic!("expected Commit");
        };
        assert_eq!(cm.subject, "feat: add github cards");
        assert_eq!(cm.additions, Some(120));
        assert_eq!(cm.files_changed, Some(2));

        let rel = parse_url("https://github.com/QAQTam/QAQHarness/releases/tag/v27.4.0").unwrap();
        let rel_json = serde_json::json!({
            "tag_name": "v27.4.0",
            "name": "v27.4.0",
            "prerelease": true,
            "published_at": "2026-12-23T08:00:00Z",
            "body": "Notes line 1"
        });
        let GitHubCardData::Release(rm) = parse_payload(&rel, &rel_json).unwrap() else {
            panic!("expected Release");
        };
        assert_eq!(rm.badge_label(), "Pre-release");
        assert_eq!(rm.published_at.as_deref(), Some("2026-12-23"));
    }
}
