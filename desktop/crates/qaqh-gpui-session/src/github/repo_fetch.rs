//! 全屏 GitHub 工作台仓库级异步读写任务（PRs / Issues / Releases）。

use std::time::Instant;

use gpui_kit::{Context, Window};
use qaqh_github::types::{IssueState, RepoSlug};

use crate::store::SessionStore;

use super::repo_data::{GitHubWorkbenchTab, LIST_TTL, auth_ready, pulse_slug};
use super::runner::{run_on_tokio, shared_client};

const LIST_LIMIT: u8 = 30;
const DETAIL_LIMIT: u8 = 40;

impl SessionStore {
    pub fn refresh_github_active_tab(&mut self, cx: &mut Context<Self>) {
        let Some(slug) = pulse_slug(self) else {
            self.refresh_github_pulse(cx);
            return;
        };
        if self.github.repo.repo_slug.as_ref() != Some(&slug) {
            self.github.repo.reset_for_repo(Some(slug.clone()));
        }
        match self.github.repo.active_tab {
            GitHubWorkbenchTab::Actions => self.refresh_github_pulse(cx),
            GitHubWorkbenchTab::Pulls => {
                self.github.repo.pulls_fetched_at = None;
                self.start_pulls_fetch(slug.clone(), cx);
                if let Some(num) = self.github.repo.selected_pull {
                    self.start_pull_detail_fetch(slug, num, cx);
                }
            }
            GitHubWorkbenchTab::Issues => {
                self.github.repo.issues_fetched_at = None;
                self.start_issues_fetch(slug.clone(), cx);
                if let Some(num) = self.github.repo.selected_issue {
                    self.start_issue_detail_fetch(slug, num, cx);
                }
            }
            GitHubWorkbenchTab::Releases => {
                self.github.repo.releases_fetched_at = None;
                self.start_releases_fetch(slug, cx);
            }
        }
        cx.notify();
    }

    pub fn ensure_github_repo_tab_loaded(&mut self, cx: &mut Context<Self>) {
        if !auth_ready(self) {
            return;
        }
        let slug = pulse_slug(self);
        if self.github.repo.repo_slug != slug {
            self.github.repo.reset_for_repo(slug.clone());
        }
        let Some(slug) = slug else {
            return;
        };
        match self.github.repo.active_tab {
            GitHubWorkbenchTab::Actions => {}
            GitHubWorkbenchTab::Pulls => {
                let stale = self
                    .github
                    .repo
                    .pulls_fetched_at
                    .is_none_or(|at| at.elapsed() >= LIST_TTL);
                if stale && !self.github.repo.pulls_loading {
                    self.start_pulls_fetch(slug, cx);
                }
            }
            GitHubWorkbenchTab::Issues => {
                let stale = self
                    .github
                    .repo
                    .issues_fetched_at
                    .is_none_or(|at| at.elapsed() >= LIST_TTL);
                if stale && !self.github.repo.issues_loading {
                    self.start_issues_fetch(slug, cx);
                }
            }
            GitHubWorkbenchTab::Releases => {
                let stale = self
                    .github
                    .repo
                    .releases_fetched_at
                    .is_none_or(|at| at.elapsed() >= LIST_TTL);
                if stale && !self.github.repo.releases_loading {
                    self.start_releases_fetch(slug, cx);
                }
            }
        }
    }

    pub fn submit_github_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.github.repo.write_busy {
            return;
        }
        let Some(slug) = pulse_slug(self) else {
            return;
        };
        let title = self
            .github
            .repo
            .issue_title_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        let body = self
            .github
            .repo
            .issue_body_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if title.trim().is_empty() {
            self.github.repo.write_notice = Some("请输入 Issue 标题".into());
            cx.notify();
            return;
        }
        if let Some(e) = &self.github.repo.issue_title_input {
            e.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if let Some(e) = &self.github.repo.issue_body_input {
            e.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.github.repo.write_busy = true;
        self.github.repo.write_notice = None;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.create_issue(&slug, &title, &body, &[])
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                store.github.repo.write_busy = false;
                match res {
                    Ok(detail) => {
                        let num = detail.number;
                        store.github.repo.creating_issue = false;
                        store.github.repo.selected_issue = Some(num);
                        store.github.repo.issue_detail = Some(detail);
                        store.github.repo.issue_comments.clear();
                        store.github.repo.write_notice = Some(format!("已创建 Issue #{num}"));
                        store.github.repo.issues_fetched_at = None;
                        if let Some(slug) = pulse_slug(store) {
                            store.start_issues_fetch(slug, cx);
                        }
                    }
                    Err(err) => {
                        store.github.repo.write_notice = Some(format!("创建失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn submit_github_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.github.repo.write_busy {
            return;
        }
        let (Some(slug), Some(number)) = (pulse_slug(self), self.github.repo.selected_issue) else {
            return;
        };
        let body = self
            .github
            .repo
            .comment_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default();
        if body.trim().is_empty() {
            return;
        }
        if let Some(e) = &self.github.repo.comment_input {
            e.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.github.repo.write_busy = true;
        self.github.repo.write_notice = None;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let slug_for_reload = slug.clone();
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.create_issue_comment(&slug, number, &body)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                store.github.repo.write_busy = false;
                match res {
                    Ok(_) => {
                        store.github.repo.write_notice = Some("评论已发布".into());
                        store.start_issue_detail_fetch(slug_for_reload, number, cx);
                    }
                    Err(err) => {
                        store.github.repo.write_notice = Some(format!("评论失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_github_issue_state(&mut self, cx: &mut Context<Self>) {
        if self.github.repo.write_busy {
            return;
        }
        let (Some(slug), Some(detail)) = (pulse_slug(self), self.github.repo.issue_detail.as_ref())
        else {
            return;
        };
        let number = detail.number;
        let next = match detail.state {
            IssueState::Open => IssueState::Closed,
            IssueState::Closed => IssueState::Open,
        };
        self.github.repo.write_busy = true;
        self.github.repo.write_notice = None;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.set_issue_state(&slug, number, next)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                store.github.repo.write_busy = false;
                match res {
                    Ok(updated) => {
                        store.github.repo.write_notice =
                            Some(format!("Issue #{number} → {}", updated.state.label()));
                        store.github.repo.issue_detail = Some(updated);
                        store.github.repo.issues_fetched_at = None;
                        if let Some(slug) = pulse_slug(store) {
                            store.start_issues_fetch(slug, cx);
                        }
                    }
                    Err(err) => {
                        store.github.repo.write_notice = Some(format!("状态更新失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn start_pulls_fetch(&mut self, slug: RepoSlug, cx: &mut Context<Self>) {
        self.github.repo.pulls_loading = true;
        self.github.repo.pulls_fault = None;
        self.github.repo.pulls_gen = self.github.repo.pulls_gen.wrapping_add(1);
        let generation = self.github.repo.pulls_gen;
        let filter = self.github.repo.pull_filter;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.list_pulls(&slug, filter, LIST_LIMIT)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                if store.github.repo.pulls_gen != generation {
                    return;
                }
                store.github.repo.pulls_loading = false;
                store.github.repo.pulls_fetched_at = Some(Instant::now());
                match res {
                    Ok(items) => {
                        let first = items.first().map(|p| p.number);
                        store.github.repo.pulls = items;
                        if store.github.repo.selected_pull.is_none()
                            && let Some(num) = first
                        {
                            store.select_github_pull(num, cx);
                        }
                    }
                    Err(err) => store.github.repo.pulls_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_pull_detail_fetch(
        &mut self,
        slug: RepoSlug,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        self.github.repo.pull_detail_loading = true;
        self.github.repo.pull_detail_fault = None;
        self.github.repo.pull_detail_gen = self.github.repo.pull_detail_gen.wrapping_add(1);
        let generation = self.github.repo.pull_detail_gen;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                let detail = api
                    .get_pull(&slug, number)
                    .await
                    .map_err(|e| e.to_string())?;
                let files = api
                    .list_pull_files(&slug, number, DETAIL_LIMIT)
                    .await
                    .map_err(|e| e.to_string())?;
                let reviews = api
                    .list_pull_reviews(&slug, number, DETAIL_LIMIT)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>((detail, files, reviews))
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                if store.github.repo.pull_detail_gen != generation {
                    return;
                }
                store.github.repo.pull_detail_loading = false;
                match res {
                    Ok((detail, files, reviews)) => {
                        store.github.repo.pull_detail = Some(detail);
                        store.github.repo.pull_files = files;
                        store.github.repo.pull_reviews = reviews;
                    }
                    Err(err) => store.github.repo.pull_detail_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_issues_fetch(&mut self, slug: RepoSlug, cx: &mut Context<Self>) {
        self.github.repo.issues_loading = true;
        self.github.repo.issues_fault = None;
        self.github.repo.issues_gen = self.github.repo.issues_gen.wrapping_add(1);
        let generation = self.github.repo.issues_gen;
        let filter = self.github.repo.issue_filter;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.list_issues(&slug, filter, LIST_LIMIT)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                if store.github.repo.issues_gen != generation {
                    return;
                }
                store.github.repo.issues_loading = false;
                store.github.repo.issues_fetched_at = Some(Instant::now());
                match res {
                    Ok(items) => {
                        let first = items.first().map(|i| i.number);
                        store.github.repo.issues = items;
                        if store.github.repo.selected_issue.is_none()
                            && !store.github.repo.creating_issue
                            && let Some(num) = first
                        {
                            store.select_github_issue(num, cx);
                        }
                    }
                    Err(err) => store.github.repo.issues_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_issue_detail_fetch(
        &mut self,
        slug: RepoSlug,
        number: u64,
        cx: &mut Context<Self>,
    ) {
        self.github.repo.issue_detail_loading = true;
        self.github.repo.issue_detail_fault = None;
        self.github.repo.issue_detail_gen = self.github.repo.issue_detail_gen.wrapping_add(1);
        let generation = self.github.repo.issue_detail_gen;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                let detail = api
                    .get_issue(&slug, number)
                    .await
                    .map_err(|e| e.to_string())?;
                let comments = api
                    .list_issue_comments(&slug, number, DETAIL_LIMIT)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>((detail, comments))
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                if store.github.repo.issue_detail_gen != generation {
                    return;
                }
                store.github.repo.issue_detail_loading = false;
                match res {
                    Ok((detail, comments)) => {
                        store.github.repo.issue_detail = Some(detail);
                        store.github.repo.issue_comments = comments;
                    }
                    Err(err) => store.github.repo.issue_detail_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn start_releases_fetch(&mut self, slug: RepoSlug, cx: &mut Context<Self>) {
        self.github.repo.releases_loading = true;
        self.github.repo.releases_fault = None;
        self.github.repo.releases_gen = self.github.repo.releases_gen.wrapping_add(1);
        let generation = self.github.repo.releases_gen;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = run_on_tokio(async move {
                let api = shared_client().api_client().map_err(|e| e.to_string())?;
                api.list_releases(&slug, 20)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .and_then(|inner| inner);
            let _ = weak.update(cx, |store, cx| {
                if store.github.repo.releases_gen != generation {
                    return;
                }
                store.github.repo.releases_loading = false;
                store.github.repo.releases_fetched_at = Some(Instant::now());
                match res {
                    Ok(items) => {
                        store.github.repo.releases = items;
                        super::navigate::apply_pending_release(store);
                        if store.github.repo.selected_release.is_none() {
                            store.github.repo.selected_release =
                                store.github.repo.releases.first().map(|r| r.id);
                        }
                    }
                    Err(err) => store.github.repo.releases_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
