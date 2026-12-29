//! 全屏 GitHub 工作台视图宿主：直接挂载当前 `SessionStore` 的 `github::page`，与右侧伴随抽屉共享同一份脉搏缓存与实时流。

use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Subscription, WeakEntity, Window, div};
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

pub struct GitHubWorkbenchView {
    session: WeakEntity<SessionStore>,
    session_entity_id: gpui_kit::EntityId,
    sidebar_width: f32,
    _sub: Subscription,
}

impl GitHubWorkbenchView {
    pub fn new(session: &Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(session, |_, _, cx| cx.notify());
        Self {
            session: session.downgrade(),
            session_entity_id: session.entity_id(),
            sidebar_width: 0.0,
            _sub: sub,
        }
    }

    pub fn matches(&self, session: &Entity<SessionStore>) -> bool {
        self.session_entity_id == session.entity_id()
    }

    pub fn set_sidebar_width(&mut self, sidebar_width: f32) {
        self.sidebar_width = sidebar_width;
    }
}

impl Render for GitHubWorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: Palette = *cx.colors();
        let Some(session) = self.session.upgrade() else {
            return div().flex_1().min_h_0().min_w_0().into_any_element();
        };
        let viewport_w = f32::from(window.viewport_size().width);
        let stage_width = (viewport_w - self.sidebar_width - 24.0).max(400.0);
        let wrap = session.read(cx).code_panel.wrap();
        let body = session.update(cx, |store, cx| {
            super::page::render(store, stage_width, wrap, &t, window, cx)
        });
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(body)
            .into_any_element()
    }
}

impl SessionStore {
    pub fn set_github_workbench_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.github.workbench_open == open {
            return;
        }
        self.github.workbench_open = open;
        if open {
            if self.git_state.status.is_none() && !self.git_state.status_loading {
                self.git_state
                    .refresh_status(&self.session_id, &self.requests);
            }
            self.on_github_surface_opened(cx);
        }
        self.sync_github_pulse(self.github.is_surface_open(), cx);
    }
}
