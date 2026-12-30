//! 账号级 GitHub 工作台状态（`ADR-0104`）：
//! 独立于单个 `SessionStore`，支持零工作区登录、仓库搜索筛选、纯远端预览与异步克隆编排。

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::input::InputState;
use gpui_kit::{AppContext as _, Context, Entity, Window};
use qaqh_github::types::{
    IssueSummary, PullListItem, ReleaseDetail, RepoListAffiliation, RepoListFilter, RepoListItem,
    WorkflowRunSummary,
};
use qaqh_protocol::{
    GitAuthGrantChallenge, WorkspaceCloneState, WorkspaceCloneView, WorkspaceEntry,
};

use super::repo_data::GitHubWorkbenchTab;
use super::runner::{
    GhAuthStatus, check_auth_status, clear_credentials, fetch_remote_repo_issues,
    fetch_remote_repo_pulls, fetch_remote_repo_releases, fetch_remote_repo_runs,
    finish_device_login, list_viewer_repos, start_device_login,
};
use super::tracker::DeviceLoginState;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneRequestParams {
    pub url: String,
    pub target_dir: String,
    pub branch: Option<String>,
    pub depth: Option<u32>,
    pub repo_name: String,
}

#[derive(Clone)]
pub struct CloneDraft {
    pub repo: RepoListItem,
    pub target_dir: String,
    pub shallow: bool,
    pub target_input: Option<Entity<InputState>>,
}

#[derive(Clone, Debug)]
pub struct PendingCloneChallenge {
    pub params: CloneRequestParams,
    pub challenge: GitAuthGrantChallenge,
}

pub struct GitHubAccountStore {
    pub auth_status: Option<GhAuthStatus>,
    pub auth_checking: bool,
    pub device_login_starting: bool,
    pub device_login: Option<DeviceLoginState>,
    pub device_login_error: Option<String>,

    pub affiliation: RepoListAffiliation,
    pub repos: Vec<RepoListItem>,
    pub repos_loading: bool,
    pub repos_fault: Option<String>,
    pub search_query: String,
    pub search_input: Option<Entity<InputState>>,
    repos_gen: u64,

    pub selected_remote: Option<RepoListItem>,
    pub remote_tab: GitHubWorkbenchTab,
    pub remote_runs: Vec<WorkflowRunSummary>,
    pub remote_pulls: Vec<PullListItem>,
    pub remote_issues: Vec<IssueSummary>,
    pub remote_releases: Vec<ReleaseDetail>,
    pub remote_loading: bool,
    pub remote_fault: Option<String>,
    remote_gen: u64,

    pub clone_draft: Option<CloneDraft>,
    pub clone_challenge: Option<PendingCloneChallenge>,
    pub active_clones: Vec<WorkspaceCloneView>,
    /// 本窗口发起克隆时记录的 `(clone_id, repo_name)`；收到终态 `Succeeded` 后仅消费一次以防重复建会话。
    pub pending_auto_open_clone: Option<(String, String)>,
    pub pending_auto_open_repo_name: Option<String>,
    pub notice: Option<String>,
}

impl Default for GitHubAccountStore {
    fn default() -> Self {
        Self {
            auth_status: None,
            auth_checking: false,
            device_login_starting: false,
            device_login: None,
            device_login_error: None,
            affiliation: RepoListAffiliation::All,
            repos: Vec::new(),
            repos_loading: false,
            repos_fault: None,
            search_query: String::new(),
            search_input: None,
            repos_gen: 0,
            selected_remote: None,
            remote_tab: GitHubWorkbenchTab::Actions,
            remote_runs: Vec::new(),
            remote_pulls: Vec::new(),
            remote_issues: Vec::new(),
            remote_releases: Vec::new(),
            remote_loading: false,
            remote_fault: None,
            remote_gen: 0,
            clone_draft: None,
            clone_challenge: None,
            active_clones: Vec::new(),
            pending_auto_open_clone: None,
            pending_auto_open_repo_name: None,
            notice: None,
        }
    }
}

pub fn matching_workspace<'a>(
    workspaces: &'a [WorkspaceEntry],
    repo_name: &str,
) -> Option<&'a WorkspaceEntry> {
    workspaces.iter().find(|ws| {
        Path::new(&ws.path)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(repo_name))
    })
}

pub fn consume_auto_open_for_clone(
    pending: &mut Option<(String, String)>,
    view: &WorkspaceCloneView,
) -> Option<(String, WorkspaceEntry)> {
    let WorkspaceCloneState::Succeeded { workspace } = &view.state else {
        return None;
    };
    let (expected_id, _) = pending.as_ref()?;
    if expected_id != &view.clone_id {
        return None;
    }
    let (_, repo_name) = pending.take()?;
    Some((repo_name, workspace.clone()))
}

impl GitHubAccountStore {
    pub fn is_ready(&self) -> bool {
        self.auth_status.as_ref().is_some_and(GhAuthStatus::is_ready)
    }

    pub fn login_label(&self) -> Option<&str> {
        match self.auth_status.as_ref()? {
            GhAuthStatus::Ready { login, .. } => login.as_deref(),
            _ => None,
        }
    }

    pub fn filtered_repos(&self) -> Vec<&RepoListItem> {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.repos
            .iter()
            .filter(|repo| {
                if q.is_empty() {
                    return true;
                }
                repo.slug
                    .name_with_owner()
                    .to_ascii_lowercase()
                    .contains(&q)
                    || repo.description.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn ensure_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索仓库名或描述…"));
        self.search_input = Some(input);
    }

    pub fn sync_search_query(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = &self.search_input {
            let next = input.read(cx).value().to_string();
            if next != self.search_query {
                self.search_query = next;
                cx.notify();
            }
        }
    }

    pub fn check_auth(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.auth_checking {
            return;
        }
        if !force && self.auth_status.is_some() {
            if self.is_ready() && self.repos.is_empty() && !self.repos_loading {
                self.refresh_repos(cx);
            }
            return;
        }
        self.auth_checking = true;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let status = check_auth_status(cx).await;
            let _ = weak.update(cx, |store, cx| {
                store.auth_checking = false;
                let ready = status.is_ready();
                store.auth_status = Some(status);
                if ready {
                    store.refresh_repos(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_device_login(&mut self, cx: &mut Context<Self>) {
        if self.device_login_starting || self.device_login.is_some() {
            return;
        }
        self.device_login_starting = true;
        self.device_login_error = None;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let started = start_device_login().await;
            match started {
                Ok(device) => {
                    let cancel = Arc::new(AtomicBool::new(false));
                    let cancel_bg = Arc::clone(&cancel);
                    let uri = device.verification_uri.clone();
                    let code = device.user_code.clone();
                    let updated = weak
                        .update(cx, |store, cx| {
                            store.device_login_starting = false;
                            store.device_login = Some(DeviceLoginState {
                                user_code: code,
                                verification_uri: uri.clone(),
                                cancel,
                            });
                            cx.open_url(&uri);
                            cx.notify();
                        })
                        .is_ok();
                    if !updated {
                        cancel_bg.store(true, Ordering::Relaxed);
                        return;
                    }
                    let finished = finish_device_login(device, cancel_bg).await;
                    let _ = weak.update(cx, |store, cx| {
                        store.device_login = None;
                        match finished {
                            Ok(snap) => {
                                store.device_login_error = None;
                                store.auth_status = Some(GhAuthStatus::Ready {
                                    login: snap.login,
                                    has_web_session: snap.capabilities.has_web_session,
                                });
                                store.refresh_repos(cx);
                            }
                            Err(err) => {
                                store.device_login_error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                }
                Err(err) => {
                    let _ = weak.update(cx, |store, cx| {
                        store.device_login_starting = false;
                        store.device_login_error = Some(err);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub fn cancel_device_login(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.device_login.take() {
            state.cancel.store(true, Ordering::Relaxed);
        }
        self.device_login_starting = false;
        self.device_login_error = None;
        cx.notify();
    }

    pub fn logout(&mut self, cx: &mut Context<Self>) {
        self.cancel_device_login(cx);
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = clear_credentials(cx).await;
            let _ = weak.update(cx, |store, cx| {
                match res {
                    Ok(()) => {
                        store.auth_status =
                            Some(GhAuthStatus::Unauthenticated("已退出 GitHub 登录".into()));
                        store.repos.clear();
                        store.repos_fault = None;
                        store.selected_remote = None;
                        store.clone_draft = None;
                        store.clone_challenge = None;
                        store.notice = None;
                    }
                    Err(err) => {
                        store.notice = Some(format!("退出失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_affiliation(&mut self, affiliation: RepoListAffiliation, cx: &mut Context<Self>) {
        if self.affiliation == affiliation {
            return;
        }
        self.affiliation = affiliation;
        self.refresh_repos(cx);
    }

    pub fn refresh_repos(&mut self, cx: &mut Context<Self>) {
        if !self.is_ready() {
            return;
        }
        self.repos_gen = self.repos_gen.wrapping_add(1);
        let req_gen = self.repos_gen;
        self.repos_loading = true;
        self.repos_fault = None;
        let filter = RepoListFilter {
            affiliation: self.affiliation,
            page: 1,
            per_page: 100,
        };
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = list_viewer_repos(filter).await;
            let _ = weak.update(cx, |store, cx| {
                if store.repos_gen != req_gen {
                    return;
                }
                store.repos_loading = false;
                match res {
                    Ok(items) => {
                        store.repos = items;
                        store.repos_fault = None;
                    }
                    Err(err) => {
                        store.repos_fault = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn select_remote_repo(&mut self, repo: RepoListItem, cx: &mut Context<Self>) {
        let changed = self
            .selected_remote
            .as_ref()
            .is_none_or(|cur| cur.slug != repo.slug);
        self.selected_remote = Some(repo);
        if changed {
            self.remote_runs.clear();
            self.remote_pulls.clear();
            self.remote_issues.clear();
            self.remote_releases.clear();
            self.remote_fault = None;
            self.refresh_remote_tab(cx);
        } else {
            cx.notify();
        }
    }

    pub fn set_remote_tab(&mut self, tab: GitHubWorkbenchTab, cx: &mut Context<Self>) {
        if self.remote_tab == tab {
            return;
        }
        self.remote_tab = tab;
        self.refresh_remote_tab(cx);
    }

    pub fn refresh_remote_tab(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.selected_remote.clone() else {
            return;
        };
        self.remote_gen = self.remote_gen.wrapping_add(1);
        let req_gen = self.remote_gen;
        self.remote_loading = true;
        self.remote_fault = None;
        let tab = self.remote_tab;
        let slug = repo.slug.clone();
        let branch = repo.default_branch.clone();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let outcome = match tab {
                GitHubWorkbenchTab::Actions => {
                    fetch_remote_repo_runs(slug, branch).await.map(RemoteTabData::Runs)
                }
                GitHubWorkbenchTab::Pulls => {
                    fetch_remote_repo_pulls(slug).await.map(RemoteTabData::Pulls)
                }
                GitHubWorkbenchTab::Issues => {
                    fetch_remote_repo_issues(slug).await.map(RemoteTabData::Issues)
                }
                GitHubWorkbenchTab::Releases => {
                    fetch_remote_repo_releases(slug).await.map(RemoteTabData::Releases)
                }
            };
            let _ = weak.update(cx, |store, cx| {
                if store.remote_gen != req_gen {
                    return;
                }
                store.remote_loading = false;
                match outcome {
                    Ok(RemoteTabData::Runs(v)) => store.remote_runs = v,
                    Ok(RemoteTabData::Pulls(v)) => store.remote_pulls = v,
                    Ok(RemoteTabData::Issues(v)) => store.remote_issues = v,
                    Ok(RemoteTabData::Releases(v)) => store.remote_releases = v,
                    Err(err) => store.remote_fault = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn open_clone_draft(
        &mut self,
        repo: RepoListItem,
        parent_dir: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = Path::new(parent_dir)
            .join(repo.slug.repo())
            .to_string_lossy()
            .into_owned();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("克隆目标路径…");
            state.set_value(&target, window, cx);
            state
        });
        self.clone_draft = Some(CloneDraft {
            repo,
            target_dir: target,
            shallow: true,
            target_input: Some(input),
        });
        self.clone_challenge = None;
        cx.notify();
    }

    pub fn upsert_clone_view(&mut self, view: WorkspaceCloneView, cx: &mut Context<Self>) {
        if let Some(slot) = self
            .active_clones
            .iter_mut()
            .find(|c| c.clone_id == view.clone_id)
        {
            *slot = view;
        } else {
            self.active_clones.insert(0, view);
        }
        self.active_clones.truncate(8);
        cx.notify();
    }
}

enum RemoteTabData {
    Runs(Vec<WorkflowRunSummary>),
    Pulls(Vec<PullListItem>),
    Issues(Vec<IssueSummary>),
    Releases(Vec<ReleaseDetail>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github::types::RepoSlug;
    use qaqh_protocol::WorkspaceId;

    fn sample_repo(full: &str, desc: &str) -> RepoListItem {
        RepoListItem {
            slug: RepoSlug::parse(full).expect("slug"),
            description: desc.into(),
            private: false,
            fork: false,
            archived: false,
            default_branch: Some("main".into()),
            html_url: format!("https://github.com/{full}"),
            clone_url: format!("https://github.com/{full}.git"),
            ssh_url: format!("git@github.com:{full}.git"),
            language: Some("Rust".into()),
            stargazers_count: 1,
            pushed_at: None,
            updated_at: None,
        }
    }

    #[test]
    fn filtered_repos_matches_slug_and_description() {
        let mut store = GitHubAccountStore::default();
        store.repos = vec![
            sample_repo("QAQTam/QAQHarness", "native agent harness"),
            sample_repo("octocat/hello-world", "sample repo"),
        ];
        store.search_query = "HARNESS".into();
        let hits = store.filtered_repos();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug.name_with_owner(), "QAQTam/QAQHarness");

        store.search_query = "sample".into();
        let hits = store.filtered_repos();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug.name_with_owner(), "octocat/hello-world");
    }

    #[test]
    fn consume_auto_open_fires_once_only_for_matching_clone_id() {
        let ws = WorkspaceEntry {
            id: WorkspaceId::new("ws-1").expect("ws"),
            path: "/work/QAQHarness".into(),
            title: "QAQHarness".into(),
            order: 0,
            session_ids: vec![],
            missing_dir: false,
        };
        let other = WorkspaceCloneView {
            clone_id: "clone-other".into(),
            url: "https://github.com/o/r.git".into(),
            target_dir: ws.path.clone(),
            state: WorkspaceCloneState::Succeeded {
                workspace: ws.clone(),
            },
            updated_at_ms: 1,
        };
        let mine = WorkspaceCloneView {
            clone_id: "clone-mine".into(),
            ..other.clone()
        };
        let mut pending = Some(("clone-mine".into(), "QAQHarness".into()));
        assert!(consume_auto_open_for_clone(&mut pending, &other).is_none());
        let first = consume_auto_open_for_clone(&mut pending, &mine);
        assert_eq!(first.map(|(n, _)| n).as_deref(), Some("QAQHarness"));
        assert!(consume_auto_open_for_clone(&mut pending, &mine).is_none());
    }
}
