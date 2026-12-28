use serde_json::Value;

use super::{
    PulseFault, ReviewDecision, classify_gh_failure, clip_log, first_failed_step, git_branch_ok,
    git_sha_ok, parse_checks, parse_jobs, parse_pulls, parse_repo,
};

fn sample_repo() -> Value {
    serde_json::json!({
        "nameWithOwner": "QAQTam/qaqh",
        "url": "https://github.com/QAQTam/qaqh"
    })
}

#[test]
fn parses_repo_pr_and_sorts_failed_checks_first() {
    let repo = parse_repo(&sample_repo()).expect("repo");
    assert_eq!(repo.name_with_owner, "QAQTam/qaqh");
    let pulls = parse_pulls(&serde_json::json!([{
        "number": 12,
        "title": "pulse",
        "isDraft": true,
        "headRefName": "feat/pulse",
        "baseRefName": "main",
        "url": "https://github.com/QAQTam/qaqh/pull/12",
        "reviewDecision": "CHANGES_REQUESTED"
    }]))
    .expect("pr");
    let pull = pulls.expect("one");
    assert!(pull.is_draft);
    assert_eq!(pull.review, Some(ReviewDecision::ChangesRequested));

    let checks = parse_checks(&serde_json::json!([
        {
            "databaseId": 1,
            "workflowName": "lint",
            "status": "completed",
            "conclusion": "success",
            "url": "https://github.com/QAQTam/qaqh/actions/runs/1",
            "startedAt": "2026-04-01T00:00:00Z",
            "updatedAt": "2026-04-01T00:00:41Z"
        },
        {
            "databaseId": 2,
            "workflowName": "ci",
            "status": "completed",
            "conclusion": "failure",
            "url": "https://github.com/QAQTam/qaqh/actions/runs/2",
            "startedAt": "2026-04-01T00:00:00Z",
            "updatedAt": "2026-04-01T00:04:00Z"
        }
    ]))
    .expect("checks");
    assert_eq!(checks[0].name, "ci");
    assert_eq!(checks[0].duration_secs, Some(240));
    assert_eq!(checks[1].duration_secs, Some(41));
}

#[test]
fn rejects_non_github_url_extra_prs_and_unsafe_names() {
    assert!(
        parse_repo(&serde_json::json!({
            "nameWithOwner": "QAQTam/qaqh",
            "url": "https://evil.example/QAQTam/qaqh"
        }))
        .is_err()
    );
    assert!(
        parse_repo(&serde_json::json!({
            "nameWithOwner": "../qaqh",
            "url": "https://github.com/QAQTam/qaqh"
        }))
        .is_err()
    );
    assert!(
        parse_pulls(&serde_json::json!([
            {"number": 1, "title": "a", "isDraft": false, "headRefName": "a", "baseRefName": "main", "url": "https://github.com/a/b/pull/1", "reviewDecision": null},
            {"number": 2, "title": "b", "isDraft": false, "headRefName": "b", "baseRefName": "main", "url": "https://github.com/a/b/pull/2", "reviewDecision": null}
        ]))
        .is_err()
    );
    assert!(!git_branch_ok("-rf"));
    assert!(!git_branch_ok("feat/../main"));
    assert!(!git_sha_ok("zz"));
    assert!(git_sha_ok("abc1234"));
}

#[test]
fn classifies_remote_and_clips_log_tail() {
    assert!(matches!(
        classify_gh_failure(
            "none of the git remotes configured for this repository point to a known GitHub host"
        ),
        PulseFault::NotGitHub(_)
    ));
    assert!(matches!(
        classify_gh_failure("fatal: not a git repository"),
        PulseFault::Git(_)
    ));
    let raw: String = (1..=100)
        .map(|n| format!("L{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (tail, truncated) = clip_log(&raw, 80);
    assert!(truncated);
    assert!(tail.starts_with("L21\n"));
    assert!(tail.ends_with("L100"));
    let jobs = parse_jobs(&serde_json::json!({
        "jobs": [{
            "name": "test",
            "status": "completed",
            "conclusion": "failure",
            "steps": [
                {"name": "setup", "conclusion": "success"},
                {"name": "cargo test", "conclusion": "failure"}
            ]
        }]
    }))
    .expect("jobs");
    assert_eq!(
        first_failed_step(&jobs).as_deref(),
        Some("test · cargo test")
    );
}
