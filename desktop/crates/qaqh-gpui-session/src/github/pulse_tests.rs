use qaqh_github::types::{
    JobSummary, PullState, PullSummary, ReviewDecision as SharedReview, RunConclusion, RunStatus,
    StepSummary, WorkflowRunSummary,
};

use super::{
    ReviewDecision, clip_log, first_failed_step, git_branch_ok, git_sha_ok, map_job, map_pull,
    map_runs,
};

#[test]
fn maps_pr_and_sorts_failed_checks_before_running_and_success() {
    let pull = map_pull(PullSummary {
        number: 12,
        title: "pulse".into(),
        state: PullState::Draft,
        head_ref: "feat/pulse".into(),
        base_ref: "main".into(),
        head_sha: Some("79678f39".into()),
        html_url: "https://github.com/QAQTam/QAQHarness/pull/12".into(),
        author: Some("QAQTam".into()),
        review: Some(SharedReview::ChangesRequested),
    });
    assert!(pull.is_draft);
    assert_eq!(pull.review, Some(ReviewDecision::ChangesRequested));

    let checks = map_runs(vec![
        WorkflowRunSummary {
            id: 1,
            run_number: Some(1),
            workflow_name: "lint".into(),
            display_title: "lint".into(),
            status: RunStatus::Completed,
            conclusion: Some(RunConclusion::Success),
            head_branch: Some("main".into()),
            head_sha: Some("79678f39".into()),
            actor: None,
            html_url: "https://github.com/QAQTam/QAQHarness/actions/runs/1".into(),
            alive_channel: None,
        },
        WorkflowRunSummary {
            id: 2,
            run_number: Some(2),
            workflow_name: "ci".into(),
            display_title: "ci".into(),
            status: RunStatus::Completed,
            conclusion: Some(RunConclusion::Failure),
            head_branch: Some("main".into()),
            head_sha: Some("79678f39".into()),
            actor: None,
            html_url: "https://github.com/QAQTam/QAQHarness/actions/runs/2".into(),
            alive_channel: None,
        },
        WorkflowRunSummary {
            id: 3,
            run_number: Some(3),
            workflow_name: "release".into(),
            display_title: "release".into(),
            status: RunStatus::InProgress,
            conclusion: None,
            head_branch: Some("main".into()),
            head_sha: Some("79678f39".into()),
            actor: None,
            html_url: "https://github.com/QAQTam/QAQHarness/actions/runs/3".into(),
            alive_channel: None,
        },
    ]);
    assert_eq!(checks[0].name, "ci");
    assert_eq!(checks[1].name, "release");
    assert_eq!(checks[2].name, "lint");
}

#[test]
fn validates_branch_sha_and_clips_log_tail() {
    assert!(!git_branch_ok("-rf"));
    assert!(!git_branch_ok("feat/../main"));
    assert!(!git_sha_ok("zz"));
    assert!(git_sha_ok("abc1234"));

    let raw: String = (1..=100)
        .map(|n| format!("L{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (tail, truncated) = clip_log(&raw, 80);
    assert!(truncated);
    assert!(tail.starts_with("L21\n"));
    assert!(tail.ends_with("L100"));

    let jobs = vec![map_job(JobSummary {
        id: 100,
        name: "test".into(),
        status: RunStatus::Completed,
        conclusion: Some(RunConclusion::Failure),
        html_url: None,
        steps: vec![
            StepSummary {
                id: None,
                number: 1,
                name: "setup".into(),
                status: RunStatus::Completed,
                conclusion: Some(RunConclusion::Success),
                started_at: None,
                completed_at: None,
                log_url: None,
            },
            StepSummary {
                id: None,
                number: 2,
                name: "cargo test".into(),
                status: RunStatus::Completed,
                conclusion: Some(RunConclusion::Failure),
                started_at: None,
                completed_at: None,
                log_url: None,
            },
        ],
    })];
    assert_eq!(
        first_failed_step(&jobs).as_deref(),
        Some("test · cargo test")
    );
}
