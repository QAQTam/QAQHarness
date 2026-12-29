//! 全屏 GitHub 工作台（`PrimarySection::GitHub`）：
//! 复用 `qaqh-gpui-session` 的 `GitHubWorkbenchView`（与右侧伴随抽屉共享同一份缓存与实时流），
//! 顶部提供工作区 / 会话切换器与返回会话入口。

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Context, FontWeight, SharedString, WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::RADIUS_CHIP;
use qaqh_gpui_kit::primitives::nav_pill;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::github::{GitHubStatusIndicator, GitHubWorkbenchView};
use qaqh_protocol::SessionId;

use crate::daemon::{DaemonStore, PrimarySection, clean_session_title};
use crate::pages::{popover_card, popover_option_row, popover_trigger};

pub(crate) fn on_enter(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    ensure_view(daemon, cx);
    sync_active(daemon, cx);
}

pub(crate) fn start_session_with_prompt(
    daemon: &mut DaemonStore,
    from_session_id: SessionId,
    title: Option<String>,
    prompt: String,
) {
    if daemon.creating_session {
        return;
    }
    let cwd = daemon
        .sessions
        .iter()
        .find(|row| row.id == from_session_id)
        .and_then(|row| row.cwd.clone())
        .or_else(|| {
            daemon
                .workspaces
                .get(daemon.new_workspace)
                .map(|w| w.path.clone())
        });
    daemon.pending_first_message =
        Some(qaqh_gpui_session::store::PendingFirstMessage::user_prompt(prompt));
    daemon.creating_session = daemon
        .requests
        .unbounded_send(qaqh_gpui_wire::bridge::BridgeRequest::Session(
            qaqh_protocol::SessionRequest::Create {
                title,
                cwd,
                tool_mode: None,
                model_selection: daemon.new_model.clone(),
                custom_tools: None,
                handoff_from: None,
                backend: Some(daemon.selected_backend.clone()),
            },
        ))
        .is_ok();
    if !daemon.creating_session {
        daemon.pending_first_message = None;
    }
}

pub(crate) fn sync_active(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let active = daemon.section == PrimarySection::GitHub;
    let current = daemon.current.clone();
    let stores = daemon.stores.clone();
    for store in stores {
        let want = active && current.as_ref().is_some_and(|cur| cur == &store);
        store.update(cx, |s, cx| s.set_github_workbench_open(want, cx));
    }
}

fn ensure_view(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) {
    let Some(session) = daemon.current.clone() else {
        daemon.github_workbench_view = None;
        return;
    };
    let matches = daemon
        .github_workbench_view
        .as_ref()
        .is_some_and(|view| view.read(cx).matches(&session));
    if !matches {
        daemon.github_workbench_view = Some(cx.new(|cx| GitHubWorkbenchView::new(&session, cx)));
    }
}

pub(crate) fn nav_item(
    daemon: &DaemonStore,
    t: &Palette,
    cx: &mut Context<DaemonStore>,
) -> AnyElement {
    let indicator = daemon
        .current
        .as_ref()
        .and_then(|cur| cur.read(cx).github_status_indicator());
    let dot_color = match indicator {
        Some(GitHubStatusIndicator::Running) => Some(t.warn),
        Some(GitHubStatusIndicator::Failed) => Some(t.bad),
        Some(GitHubStatusIndicator::Passed) => Some(t.ok),
        None => None,
    };
    let pill = nav_pill(
        "sb-nav-github",
        IconName::Github,
        "GitHub",
        None,
        !daemon.settings_open && daemon.section == PrimarySection::GitHub,
        t,
        cx.listener(|daemon, _, window, cx| {
            daemon.navigate(PrimarySection::GitHub, window, cx);
        }),
    );
    div()
        .relative()
        .child(pill)
        .children(dot_color.map(|color| {
            div()
                .absolute()
                .top(px(10.))
                .right(px(10.))
                .size(px(6.))
                .rounded_full()
                .bg(color)
        }))
        .into_any_element()
}

pub(crate) fn page(
    daemon: &mut DaemonStore,
    _window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    ensure_view(daemon, cx);
    let header = render_header(daemon, cx, t);
    let body = if let Some(view) = daemon.github_workbench_view.clone() {
        let sidebar_width = if daemon.sidebar_open {
            daemon.workbench.sidebar_width.unwrap_or(264.0) + 8.0
        } else {
            0.0
        };
        view.update(cx, |v, _| v.set_sidebar_width(sidebar_width));
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(view)
            .into_any_element()
    } else {
        render_empty(daemon, cx, t)
    };
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(body)
        .into_any_element()
}

fn render_header(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let weak = cx.entity().downgrade();
    let t_copy = *t;
    let active_sid = daemon
        .current
        .as_ref()
        .map(|cur| cur.read(cx).session_id.clone());
    let active_label = active_sid
        .as_ref()
        .and_then(|sid| daemon.sessions.iter().find(|s| &s.id == sid))
        .map(|row| {
            row.workspace_id
                .as_ref()
                .and_then(|wid| daemon.workspaces.iter().find(|w| &w.id == wid))
                .map(|w| w.title.clone())
                .unwrap_or_else(|| clean_session_title(row, &daemon.workspaces).to_string())
        })
        .unwrap_or_else(|| "选择工作区".to_owned());
    let active_short: String = active_label.chars().take(24).collect();
    let session_opts: Vec<(SessionId, String, Option<String>)> = daemon
        .sessions
        .iter()
        .filter(|s| !s.archived)
        .map(|row| {
            let title = clean_session_title(row, &daemon.workspaces).to_string();
            let ws = row
                .workspace_id
                .as_ref()
                .and_then(|wid| daemon.workspaces.iter().find(|w| &w.id == wid))
                .map(|w| w.title.clone());
            (row.id.clone(), title, ws)
        })
        .collect();

    let picker = Popover::new("gh-wb-session-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "gh-wb-session-btn",
            IconName::Folder,
            active_short,
            "切换 GitHub 工作台绑定的工作区与会话",
            t,
        ))
        .content(move |_state, _window, cx| {
            let popover: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card_box = popover_card(&t_copy, 290.);
            card_box = card_box.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t_copy.faint)
                    .child("选择工作区 / 会话"),
            );
            let mut scroll = div()
                .id("gh-wb-session-list")
                .max_h(px(280.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_0p5();
            if session_opts.is_empty() {
                scroll = scroll.child(
                    div()
                        .px_2()
                        .py_2()
                        .text_xs()
                        .text_color(t_copy.dim)
                        .child("暂无活跃会话"),
                );
            } else {
                for (sid, title, ws) in &session_opts {
                    let is_sel = active_sid.as_ref() == Some(sid);
                    let sid_owned = sid.clone();
                    let w = weak.clone();
                    let pop = popover.clone();
                    scroll = scroll.child(popover_option_row(
                        SharedString::from(format!("gh-wb-sess-{sid}")),
                        SharedString::from(title.clone()),
                        ws.clone().map(SharedString::from),
                        is_sel,
                        &t_copy,
                        move |window, cx| {
                            let sid = sid_owned.clone();
                            let _ = w.update(cx, |daemon, cx| {
                                daemon.select(sid, window, cx);
                                daemon.navigate(PrimarySection::GitHub, window, cx);
                            });
                            let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                        },
                    ));
                }
            }
            card_box.child(scroll)
        });

    let wrap = daemon
        .current
        .as_ref()
        .is_some_and(|cur| cur.read(cx).code_panel.wrap());
    let has_session = daemon.current.is_some();

    let mut right = div().flex().items_center().gap_1p5().flex_shrink_0();
    if has_session {
        right = right
            .child(
                div()
                    .id("gh-wb-wrap")
                    .size(px(26.))
                    .rounded(px(RADIUS_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(wrap, |el| el.bg(t.accent_soft))
                    .hover(|style| style.bg(t.hover))
                    .tooltip(move |window, cx| {
                        Tooltip::new(if wrap {
                            "自动换行：已开启"
                        } else {
                            "自动换行：已关闭"
                        })
                        .build(window, cx)
                    })
                    .child(
                        Icon::new(IconName::TextWrap)
                            .with_size(Size::XSmall)
                            .text_color(if wrap { t.accent } else { t.dim }),
                    )
                    .on_click(cx.listener(|daemon, _, _, cx| {
                        if let Some(cur) = daemon.current.clone() {
                            cur.update(cx, |store, cx| {
                                store.code_panel.toggle_wrap();
                                cx.notify();
                            });
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("gh-wb-back-session")
                    .size(px(26.))
                    .rounded(px(RADIUS_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(t.hover))
                    .tooltip(|window, cx| Tooltip::new("返回当前会话").build(window, cx))
                    .child(
                        Icon::new(IconName::MessageSquare)
                            .with_size(Size::XSmall)
                            .text_color(t.dim),
                    )
                    .on_click(cx.listener(|daemon, _, _, cx| {
                        daemon.section = PrimarySection::Home;
                        daemon.new_session_open = false;
                        daemon.settings_open = false;
                        daemon.page_epoch = daemon.page_epoch.wrapping_add(1);
                        daemon.sync_sidebar_for_side_panel(cx);
                        cx.notify();
                    })),
            );
    }

    div()
        .h(px(46.))
        .px_4()
        .flex_shrink_0()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .min_w_0()
                .child(
                    Icon::new(IconName::Github)
                        .with_size(Size::Small)
                        .text_color(t.text),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text)
                        .child("GitHub 工作台"),
                )
                .child(picker),
        )
        .child(right)
        .into_any_element()
}

fn render_empty(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let first_sid = daemon
        .sessions
        .iter()
        .find(|s| !s.archived)
        .map(|s| s.id.clone());
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_6()
        .child(
            Icon::new(IconName::Github)
                .with_size(Size::Medium)
                .text_color(t.faint),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child("尚未绑定工作区"),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child("打开一个会话或从上方切换器选择工作区，即可查看 Actions 实时流与仓库状态。"),
        )
        .children(first_sid.map(|sid| {
            div()
                .id("gh-wb-open-recent")
                .mt_2()
                .px_3()
                .py_1p5()
                .rounded(px(RADIUS_CHIP))
                .bg(t.accent_soft)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.accent)
                .cursor_pointer()
                .hover(|style| style.bg(t.hover))
                .on_click(cx.listener(move |daemon, _, window, cx| {
                    daemon.select(sid.clone(), window, cx);
                    daemon.navigate(PrimarySection::GitHub, window, cx);
                }))
                .child("打开最近会话")
        }))
        .into_any_element()
}
