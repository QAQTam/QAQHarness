//! GitHub 抽屉状态：登录态探测 + 工作区脉搏轮询。
//! 不扫聊天记录，不写远端；引用只来自工作区的 origin / 当前分支 / HEAD。

use gpui_kit::{Context, Task};

use crate::store::SessionStore;

use super::pulse::PulseState;
use super::runner::{GhAuthStatus, check_auth_status};

#[derive(Default)]
pub struct GitHubSessionState {
    pub auth_status: Option<GhAuthStatus>,
    pub auth_checking: bool,
    pub pulse: PulseState,
    /// 独立 GitHub 抽屉是否展开。与 Overview 互斥，不占用 `DrawerTab`。
    pub drawer_open: bool,
    pub(crate) pulse_poll: Option<Task<()>>,
}

impl SessionStore {
    /// 触发一次 `gh auth status` 探测（仅在首次展开抽屉或用户显式刷新时）。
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
                if store.github.drawer_open {
                    store.ensure_pulse_fetch(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
