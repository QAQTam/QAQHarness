//! 全屏 GitHub 工作台视图宿主：分段页签（Actions / PRs / Issues / Releases），
//! 与右侧伴随抽屉共享同一份 `SessionStore` 脉搏缓存、凭据与实时流。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, SharedString, Subscription, WeakEntity, Window, div, px};
use qaqh_gpui_kit::kit::RADIUS_CHIP;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

use super::card::spin_icon;
use super::repo_data::GitHubWorkbenchTab;
use super::repo_tabs::icon_action;

pub struct GitHubWorkbenchView {
    session: WeakEntity<SessionStore>,
    sidebar_width: f32,
    _sub: Subscription,
}

impl GitHubWorkbenchView {
    pub fn new(session: &Entity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(session, |_, _, cx| cx.notify());
        Self {
            session: session.downgrade(),
            sidebar_width: 0.0,
            _sub: sub,
        }
    }

    pub fn matches(&self, session: &Entity<SessionStore>) -> bool {
        self.session.upgrade().is_some_and(|cur| &cur == session)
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
        let (tab_bar, body) = session.update(cx, |store, cx| {
            let active_tab = store.github.repo.active_tab;
            let pr_count = store.github.repo.pulls.len();
            let issue_count = store.github.repo.issues.len();
            let rel_count = store.github.repo.releases.len();
            let loading = store.github.repo.active_tab_loading();
            let slug_label = store
                .github
                .pulse
                .snapshot
                .as_ref()
                .map(|s| s.repo.name_with_owner.clone());
            let slug_changed = store
                .github
                .repo
                .repo_slug
                .as_ref()
                .map(|s| s.name_with_owner())
                != slug_label.as_deref();
            if slug_changed && slug_label.is_some() {
                store.ensure_github_repo_tab_loaded(cx);
            }

            let tab_bar = div()
                .h(px(34.))
                .px_3()
                .flex_shrink_0()
                .border_b_1()
                .border_color(t.border_subtle)
                .bg(t.surface_subtle)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(GitHubWorkbenchTab::ALL.into_iter().map(|tab| {
                            let active = active_tab == tab;
                            let count = match tab {
                                GitHubWorkbenchTab::Actions => None,
                                GitHubWorkbenchTab::Pulls if pr_count > 0 => Some(pr_count),
                                GitHubWorkbenchTab::Issues if issue_count > 0 => Some(issue_count),
                                GitHubWorkbenchTab::Releases if rel_count > 0 => Some(rel_count),
                                _ => None,
                            };
                            let label = match count {
                                Some(n) => format!("{} ({n})", tab.label()),
                                None => tab.label().to_owned(),
                            };
                            div()
                                .id(SharedString::from(format!("gh-wb-tab-{}", tab.label())))
                                .px_2p5()
                                .py_1()
                                .rounded(px(RADIUS_CHIP))
                                .text_xs()
                                .cursor_pointer()
                                .when(active, |el| el.bg(t.accent_soft).text_color(t.accent))
                                .when(!active, |el| {
                                    el.text_color(t.dim)
                                        .hover(|s| s.bg(t.hover).text_color(t.text))
                                })
                                .on_click(cx.listener(move |store, _, _, cx| {
                                    store.set_github_wb_tab(tab, cx);
                                }))
                                .child(SharedString::from(label))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(slug_label.map(|slug| {
                            div()
                                .text_xs()
                                .text_color(t.faint)
                                .child(SharedString::from(slug))
                        }))
                        .child(if loading {
                            spin_icon(SharedString::from("gh-wb-tab-spin"), t.accent, true)
                        } else {
                            icon_action(
                                "gh-wb-tab-refresh",
                                IconName::RefreshCw,
                                "刷新当前页签",
                                t.dim,
                                &t,
                                cx.listener(|store, _, _, cx| {
                                    store.refresh_github_active_tab(cx);
                                }),
                            )
                        }),
                );

            let body = match active_tab {
                GitHubWorkbenchTab::Actions => {
                    super::page::render(store, stage_width, wrap, &t, window, cx).into_any_element()
                }
                GitHubWorkbenchTab::Pulls => super::repo_tabs::render_pulls_tab(store, &t, cx),
                GitHubWorkbenchTab::Issues => {
                    super::repo_issues_tab::render_issues_tab(store, &t, window, cx)
                }
                GitHubWorkbenchTab::Releases => {
                    super::repo_releases_tab::render_releases_tab(store, &t, cx)
                }
            };
            (tab_bar, body)
        });
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_bar)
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
            self.ensure_github_repo_tab_loaded(cx);
        }
        self.sync_github_pulse(self.github.is_surface_open(), cx);
    }
}
