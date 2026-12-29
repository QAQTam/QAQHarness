//! 已识别的 GitHub 链接优先进入当前会话工作台。
//! 跨仓、commit、以及不在 HEAD 检查列表里的 run 留给浏览器。

use gpui_kit::Context;
use qaqh_github::types::{IssueFilter, PullFilter, ReleaseDetail, RepoSlug};

use crate::store::{SessionNavEvent, SessionStore};

use super::repo_data::{GitHubWorkbenchTab, pulse_slug};
use super::types::{GitHubKind, GitHubRef, GitHubTarget};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GitHubOpenPlan {
    Browser,
    Pull { number: u64 },
    Issue { number: u64 },
    Release { tag: String },
    ActionRun { run_id: u64, job_id: Option<u64> },
}

pub(super) fn plan_github_open(
    slug: Option<&RepoSlug>,
    reference: &GitHubRef,
    head_run_ids: &[u64],
) -> GitHubOpenPlan {
    let Some(slug) = slug else {
        return GitHubOpenPlan::Browser;
    };
    if !same_repo(slug, reference) {
        return GitHubOpenPlan::Browser;
    }
    match (&reference.kind, &reference.target) {
        (GitHubKind::Pull, GitHubTarget::Number(number)) => {
            GitHubOpenPlan::Pull { number: *number }
        }
        (GitHubKind::Issue, GitHubTarget::Number(number)) => {
            GitHubOpenPlan::Issue { number: *number }
        }
        (GitHubKind::Release, GitHubTarget::ReleaseTag(tag)) => {
            GitHubOpenPlan::Release { tag: tag.clone() }
        }
        (GitHubKind::ActionRun, GitHubTarget::ActionRun { run_id, job_id })
            if head_run_ids.contains(run_id) =>
        {
            GitHubOpenPlan::ActionRun {
                run_id: *run_id,
                job_id: *job_id,
            }
        }
        _ => GitHubOpenPlan::Browser,
    }
}

pub(super) fn release_id_for_tag(releases: &[ReleaseDetail], tag: &str) -> Option<u64> {
    releases
        .iter()
        .find(|release| release.tag_name == tag)
        .map(|release| release.id)
}

fn same_repo(slug: &RepoSlug, reference: &GitHubRef) -> bool {
    slug.owner().eq_ignore_ascii_case(&reference.owner)
        && slug.repo().eq_ignore_ascii_case(&reference.repo)
}

fn head_run_ids(store: &SessionStore) -> Vec<u64> {
    store
        .github
        .pulse
        .snapshot
        .as_ref()
        .map(|snap| snap.checks.iter().map(|check| check.id).collect())
        .unwrap_or_default()
}

/// 应用路由。返回 `true` 表示已切到工作台。
pub(super) fn open_github_ref(
    store: &mut SessionStore,
    reference: &GitHubRef,
    cx: &mut Context<SessionStore>,
) -> bool {
    let slug = pulse_slug(store);
    let runs = head_run_ids(store);
    match plan_github_open(slug.as_ref(), reference, &runs) {
        GitHubOpenPlan::Browser => false,
        GitHubOpenPlan::Pull { number } => {
            if store.github.repo.pull_filter != PullFilter::All {
                store.set_github_pull_filter(PullFilter::All, cx);
            }
            store.select_github_pull(number, cx);
            store.set_github_wb_tab(GitHubWorkbenchTab::Pulls, cx);
            reveal_workbench(store, cx);
            true
        }
        GitHubOpenPlan::Issue { number } => {
            if store.github.repo.issue_filter != IssueFilter::All {
                store.set_github_issue_filter(IssueFilter::All, cx);
            }
            store.select_github_issue(number, cx);
            store.set_github_wb_tab(GitHubWorkbenchTab::Issues, cx);
            reveal_workbench(store, cx);
            true
        }
        GitHubOpenPlan::Release { tag } => {
            store.set_github_wb_tab(GitHubWorkbenchTab::Releases, cx);
            store.github.repo.pending_release_tag = Some(tag);
            apply_pending_release(store);
            reveal_workbench(store, cx);
            true
        }
        GitHubOpenPlan::ActionRun { run_id, job_id } => {
            store.github.pulse.pending_job_id = job_id;
            store.set_github_wb_tab(GitHubWorkbenchTab::Actions, cx);
            store.select_github_check(run_id, cx);
            reveal_workbench(store, cx);
            true
        }
    }
}

pub(super) fn apply_pending_release(store: &mut SessionStore) {
    let Some(tag) = store.github.repo.pending_release_tag.clone() else {
        return;
    };
    if store.github.repo.releases_loading {
        return;
    }
    if let Some(id) = release_id_for_tag(&store.github.repo.releases, &tag) {
        store.github.repo.selected_release = Some(id);
    }
    store.github.repo.pending_release_tag = None;
}

fn reveal_workbench(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    super::drawer::close(store, cx);
    cx.emit(SessionNavEvent::OpenGitHubWorkbench);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::parse_url;

    fn slug() -> RepoSlug {
        RepoSlug::new("QAQTam", "QAQHarness").unwrap()
    }

    fn release(id: u64, tag: &str) -> ReleaseDetail {
        ReleaseDetail {
            id,
            tag_name: tag.to_owned(),
            name: None,
            body: String::new(),
            is_draft: false,
            is_prerelease: false,
            author: String::new(),
            html_url: String::new(),
            published_at: None,
            assets: Vec::new(),
        }
    }

    #[test]
    fn same_repo_objects_stay_in_app_and_the_rest_use_the_browser() {
        let slug = slug();
        let pr = parse_url("https://github.com/qaqtam/QAQHarness/pull/12").unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &pr, &[]),
            GitHubOpenPlan::Pull { number: 12 }
        );

        let issue = parse_url("https://github.com/QAQTam/QAQHarness/issues/3").unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &issue, &[]),
            GitHubOpenPlan::Issue { number: 3 }
        );

        let rel = parse_url("https://github.com/QAQTam/QAQHarness/releases/tag/v27.4.0").unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &rel, &[]),
            GitHubOpenPlan::Release {
                tag: "v27.4.0".to_owned()
            }
        );

        let other = parse_url("https://github.com/rust-lang/rust/issues/1").unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &other, &[]),
            GitHubOpenPlan::Browser
        );

        let commit = parse_url("https://github.com/QAQTam/QAQHarness/commit/45200d1c9abc").unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &commit, &[]),
            GitHubOpenPlan::Browser
        );
        assert_eq!(plan_github_open(None, &pr, &[]), GitHubOpenPlan::Browser);
    }

    #[test]
    fn action_run_opens_in_app_only_when_the_head_check_list_has_it() {
        let slug = slug();
        let run = parse_url("https://github.com/QAQTam/QAQHarness/actions/runs/98765/job/112233")
            .unwrap();
        assert_eq!(
            plan_github_open(Some(&slug), &run, &[]),
            GitHubOpenPlan::Browser
        );
        assert_eq!(
            plan_github_open(Some(&slug), &run, &[98765]),
            GitHubOpenPlan::ActionRun {
                run_id: 98765,
                job_id: Some(112233),
            }
        );
    }

    #[test]
    fn release_tag_resolves_to_the_listed_id() {
        let releases = vec![release(7, "v1"), release(9, "v2")];
        assert_eq!(release_id_for_tag(&releases, "v2"), Some(9));
        assert_eq!(release_id_for_tag(&releases, "missing"), None);
    }
}
