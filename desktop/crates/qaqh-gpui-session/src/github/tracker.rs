//! 会话级 GitHub 引用跟踪与单定时器分频轮询（仅在概览抽屉 `Git` 页签打开时运行）。

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::{Context, Task};

use crate::code_panel::DrawerTab;
use crate::store::SessionStore;

use super::cache::{is_due, request_fetch};
use super::discovery::{MAX_BOUND_REFS, scan_session};
use super::pulse::PulseState;
use super::runner::{GhAuthStatus, check_auth_status};
use super::types::{GitHubCacheKey, GitHubRef};

const POLL_TICK: Duration = Duration::from_secs(5);
const MAX_FETCH_PER_TICK: usize = 4;

#[derive(Default)]
pub struct GitHubSessionState {
    pub refs: Vec<GitHubRef>,
    pub dismissed: HashSet<GitHubCacheKey>,
    /// `None` 时按条目数自动决定（1..=3 默认展开，>3 默认收起）；用户点过则保留选择。
    pub expanded_override: Option<bool>,
    pub auth_status: Option<GhAuthStatus>,
    pub auth_checking: bool,
    pub pulse: PulseState,
    last_scan_sig: Option<(usize, usize, usize)>,
    poll_task: Option<Task<()>>,
    pub(crate) pulse_poll: Option<Task<()>>,
}

impl GitHubSessionState {
    pub fn is_expanded(&self) -> bool {
        self.expanded_override.unwrap_or(self.refs.len() <= 3)
    }

    pub fn toggle_expanded(&mut self) {
        self.expanded_override = Some(!self.is_expanded());
    }

    pub fn dismiss(&mut self, reference: &GitHubRef) {
        let key = reference.cache_key();
        self.dismissed.insert(key.clone());
        self.refs.retain(|r| r.cache_key() != key);
    }

    pub fn should_poll_api(&self) -> bool {
        !matches!(
            self.auth_status,
            Some(GhAuthStatus::Unauthenticated(_) | GhAuthStatus::MissingTool)
        )
    }
}

impl SessionStore {
    /// 廉价签名判定是否重扫已加载时间线与工具输出，避免每帧全量扫描。
    pub(crate) fn scan_github_refs_if_needed(&mut self) {
        let finished_tools = self
            .tools
            .iter()
            .filter(|t| t.finished_at_ms.is_some())
            .count();
        let sig = (self.entries.len(), self.tools.len(), finished_tools);
        if self.github.last_scan_sig == Some(sig) {
            return;
        }
        self.github.last_scan_sig = Some(sig);
        let discovered = scan_session(&self.entries, &self.tools);
        self.github.refs = discovered
            .into_iter()
            .filter(|r| !self.github.dismissed.contains(&r.cache_key()))
            .take(MAX_BOUND_REFS)
            .collect();
    }

    /// 触发一次 `gh auth status` 探测（仅在首次出现引用或用户显式刷新时）。
    pub(crate) fn check_github_auth(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.github.auth_checking {
            return;
        }
        if !force && self.github.auth_status.is_some() {
            return;
        }
        self.github.auth_checking = true;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let status = check_auth_status(cx).await;
            let _ = weak.update(cx, |store, cx| {
                store.github.auth_checking = false;
                store.github.auth_status = Some(status);
                if store.code_panel.is_open() && store.code_panel.tab == DrawerTab::GitHub {
                    store.ensure_pulse_fetch(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 显式刷新全部已绑定引用并重新探测登录态。
    pub fn refresh_github_refs(&mut self, cx: &mut Context<Self>) {
        self.github.last_scan_sig = None;
        self.scan_github_refs_if_needed();
        self.check_github_auth(true, cx);
        let session = cx.weak_entity();
        let refs = self.github.refs.clone();
        for gh_ref in refs {
            request_fetch(gh_ref, true, session.clone(), cx);
        }
        cx.notify();
    }

    /// 维护单定时器 GitHub 状态轮询（抽屉关闭或切走 Git 页签立即取消）。
    pub(crate) fn sync_github_poll_task(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.github.poll_task = None;
            return;
        }
        self.scan_github_refs_if_needed();
        if self.github.refs.is_empty() {
            self.github.poll_task = None;
            return;
        }
        self.check_github_auth(false, cx);
        if !self.github.should_poll_api() {
            self.github.poll_task = None;
            return;
        }
        if self.github.poll_task.is_some() {
            return;
        }
        // 首帧立即拉取一次到期引用（最多 MAX_FETCH_PER_TICK 个并发子进程）
        self.poll_due_github_refs(cx);

        let weak = cx.weak_entity();
        self.github.poll_task = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(POLL_TICK).await;
                let keep_going = weak
                    .update(cx, |store, cx| {
                        let still_active = store.code_panel.is_open()
                            && store.code_panel.tab == DrawerTab::Git
                            && store.github.should_poll_api();
                        if !still_active {
                            store.github.poll_task = None;
                            return false;
                        }
                        store.scan_github_refs_if_needed();
                        if store.github.refs.is_empty() {
                            store.github.poll_task = None;
                            return false;
                        }
                        if store.poll_due_github_refs(cx) > 0 {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn poll_due_github_refs(&self, cx: &mut Context<Self>) -> usize {
        let session = cx.weak_entity();
        let mut dispatched = 0usize;
        for gh_ref in &self.github.refs {
            if dispatched >= MAX_FETCH_PER_TICK {
                break;
            }
            if is_due(cx, gh_ref) && request_fetch(gh_ref.clone(), false, session.clone(), cx) {
                dispatched += 1;
            }
        }
        dispatched
    }
}
