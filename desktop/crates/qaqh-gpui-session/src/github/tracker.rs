//! GitHub 抽屉状态：凭据探测、内置 OAuth App Device Flow 登录、工作区脉搏轮询与运行中 CI 实时尾随。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{Context, ScrollHandle, Task};
use qaqh_github::types::RepoSlug;

use crate::store::SessionStore;

use super::live_tail::LiveTailState;
use super::pulse::PulseState;
use super::runner::{
    GhAuthStatus, cancel_workflow_run, capture_web_session_cdp, check_auth_status,
    clear_credentials, finish_device_login, rerun_failed_jobs, start_device_login,
};

#[derive(Clone, Debug)]
pub struct DeviceLoginState {
    pub user_code: String,
    pub verification_uri: String,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct GitHubSessionState {
    pub auth_status: Option<GhAuthStatus>,
    pub auth_checking: bool,
    pub device_login_starting: bool,
    pub device_login: Option<DeviceLoginState>,
    pub device_login_error: Option<String>,
    pub web_login_cancel: Option<Arc<AtomicBool>>,
    pub action_busy: bool,
    pub action_notice: Option<String>,
    pub pulse: PulseState,
    pub checks_scroll: ScrollHandle,
    pub live_tail: LiveTailState,
    pub repo: super::repo_data::RepoWorkbenchState,
    /// 独立 GitHub 抽屉是否展开。与 Overview 互斥，不占用 `DrawerTab`。
    pub drawer_open: bool,
    pub workbench_open: bool,
    pub(crate) pulse_poll: Option<Task<()>>,
}

impl GitHubSessionState {
    pub fn is_surface_open(&self) -> bool {
        self.drawer_open || self.workbench_open
    }
}

impl SessionStore {
    /// 读取 `~/.qaqh/github/credentials.enc` 的脱敏认证状态（零外部子进程）。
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
                store.ensure_pulse_fetch(cx);
                if store.github.is_surface_open() {
                    store.sync_github_live_tail(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_github_device_login(&mut self, cx: &mut Context<Self>) {
        if self.github.device_login_starting || self.github.device_login.is_some() {
            return;
        }
        self.github.device_login_starting = true;
        self.github.device_login_error = None;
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
                            store.github.device_login_starting = false;
                            store.github.device_login = Some(DeviceLoginState {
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
                        store.github.device_login = None;
                        match finished {
                            Ok(snap) => {
                                store.github.device_login_error = None;
                                store.github.auth_status = Some(GhAuthStatus::Ready {
                                    login: snap.login,
                                    has_web_session: snap.capabilities.has_web_session,
                                });
                                store.refresh_github_pulse(cx);
                            }
                            Err(err) => {
                                store.github.device_login_error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                }
                Err(err) => {
                    let _ = weak.update(cx, |store, cx| {
                        store.github.device_login_starting = false;
                        store.github.device_login_error = Some(err);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub fn cancel_github_device_login(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.github.device_login.take() {
            state.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(cancel) = self.github.web_login_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.github.device_login_starting = false;
        self.github.device_login_error = None;
        cx.notify();
    }

    pub fn start_github_web_cdp_login(&mut self, cx: &mut Context<Self>) {
        if self.github.web_login_cancel.is_some() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        self.github.web_login_cancel = Some(cancel);
        self.github.action_notice =
            Some("已拉起本机浏览器（CDP），请在弹出窗口登录 GitHub…".into());
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = capture_web_session_cdp(cancel_bg).await;
            let _ = weak.update(cx, |store, cx| {
                store.github.web_login_cancel = None;
                match result {
                    Ok(snap) => {
                        store.github.action_notice =
                            Some("已采集 GitHub 网页登录态，运行中 CI 实时流已解锁".into());
                        if snap.capabilities.has_oauth_token {
                            store.github.auth_status = Some(GhAuthStatus::Ready {
                                login: snap.login,
                                has_web_session: snap.capabilities.has_web_session,
                            });
                        }
                        store.sync_github_live_tail(cx);
                    }
                    Err(err) => {
                        store.github.action_notice = Some(format!("网页登录未完成：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn logout_github(&mut self, cx: &mut Context<Self>) {
        self.cancel_github_device_login(cx);
        self.github.live_tail.reset();
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let result = clear_credentials(cx).await;
            let _ = weak.update(cx, |store, cx| {
                match result {
                    Ok(()) => {
                        store.github.auth_status =
                            Some(GhAuthStatus::Unauthenticated("已退出 GitHub 登录".into()));
                        store.github.pulse.snapshot = None;
                        store.github.pulse.detail = None;
                        store.github.pulse.selected_job = None;
                        store.github.pulse.job_log = None;
                        store.github.pulse.cache.clear();
                        store.github.action_notice = None;
                    }
                    Err(err) => {
                        store.github.action_notice = Some(format!("退出失败：{err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn rerun_selected_github_run(&mut self, cx: &mut Context<Self>) {
        self.dispatch_github_run_action(true, cx);
    }

    pub fn cancel_selected_github_run(&mut self, cx: &mut Context<Self>) {
        self.dispatch_github_run_action(false, cx);
    }

    fn dispatch_github_run_action(&mut self, rerun: bool, cx: &mut Context<Self>) {
        if self.github.action_busy {
            return;
        }
        let Some(run_id) = self.github.pulse.selected else {
            return;
        };
        let Some(slug) = self
            .github
            .pulse
            .snapshot
            .as_ref()
            .and_then(|s| RepoSlug::parse(&s.repo.name_with_owner).ok())
        else {
            return;
        };
        self.github.action_busy = true;
        self.github.action_notice = None;
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            let res = if rerun {
                rerun_failed_jobs(slug, run_id).await
            } else {
                cancel_workflow_run(slug, run_id).await
            };
            let _ = weak.update(cx, |store, cx| {
                store.github.action_busy = false;
                match res {
                    Ok(()) => {
                        store.github.action_notice = Some(if rerun {
                            "已触发失败任务重跑".into()
                        } else {
                            "已发送取消运行请求".into()
                        });
                        store.github.pulse.trigger_burst();
                        store.refresh_github_pulse(cx);
                    }
                    Err(err) => {
                        store.github.action_notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
