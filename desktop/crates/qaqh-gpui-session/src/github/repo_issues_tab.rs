//! 全屏 GitHub 工作台的 Issues 分栏视图：筛选、详情、评论、新建、关开状态与「交给 AI 处理」。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, px};
use qaqh_github::types::{IssueFilter, IssueState};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::card::spin_icon;
use super::repo_tabs::{chip, icon_action, short_date, state_hint};

const SIDEBAR_WIDTH: f32 = 260.0;

pub(super) fn render_issues_tab(
    store: &mut SessionStore,
    t: &Palette,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    store.ensure_github_issue_inputs(window, cx);
    let repo = &store.github.repo;
    let active_filter = repo.issue_filter;

    let filter_bar = div()
        .px_2()
        .py_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_1()
        .child(
            div().flex().items_center().gap_1().children(
                [IssueFilter::Open, IssueFilter::Closed, IssueFilter::All]
                    .into_iter()
                    .map(|filter| {
                        let active = active_filter == filter;
                        div()
                            .id(SharedString::from(format!(
                                "gh-issue-filter-{}",
                                filter.as_query_str()
                            )))
                            .px_2()
                            .py_0p5()
                            .rounded(px(RADIUS_CHIP))
                            .text_xs()
                            .cursor_pointer()
                            .when(active, |el| el.bg(t.accent_soft).text_color(t.accent))
                            .when(!active, |el| {
                                el.text_color(t.dim)
                                    .hover(|s| s.bg(t.hover).text_color(t.text))
                            })
                            .on_click(cx.listener(move |store, _, _, cx| {
                                store.set_github_issue_filter(filter, cx);
                            }))
                            .child(filter.label())
                    }),
            ),
        )
        .child(icon_action(
            "gh-issue-new-toggle",
            IconName::Plus,
            "新建 Issue",
            if repo.creating_issue { t.accent } else { t.dim },
            t,
            cx.listener(|store, _, window, cx| {
                store.toggle_create_issue_form(window, cx);
            }),
        ));

    let mut list_scroll = div()
        .id("gh-wb-issues-list")
        .flex_1()
        .min_h_0()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .overflow_y_scrollbar();

    if let Some(err) = repo.issues_fault.as_deref() {
        list_scroll = list_scroll.child(
            div()
                .p_2()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载失败：{err}"))),
        );
    } else if repo.issues_loading && repo.issues.is_empty() {
        list_scroll = list_scroll.child(state_hint("正在加载 Issues…", t));
    } else if repo.issues.is_empty() {
        list_scroll = list_scroll.child(state_hint("当前筛选下没有 Issue", t));
    } else {
        for item in &repo.issues {
            let num = item.number;
            let active = !repo.creating_issue && repo.selected_issue == Some(num);
            let (icon, color) = match item.state {
                IssueState::Open => (IconName::CircleDot, t.ok),
                IssueState::Closed => (IconName::CircleCheck, t.syn_keyword),
            };
            list_scroll = list_scroll.child(
                div()
                    .id(SharedString::from(format!("gh-wb-issue-row-{num}")))
                    .p_2()
                    .rounded(px(RADIUS_CHIP))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(active, |el| el.bg(t.accent_soft))
                    .when(!active, |el| el.hover(|s| s.bg(t.hover)))
                    .on_click(cx.listener(move |store, _, _, cx| {
                        store.select_github_issue(num, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text)
                                    .child(SharedString::from(item.title.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(format!("#{num}")))
                            .child(SharedString::from(format!("@{}", item.author)))
                            .when(item.comments_count > 0, |el| {
                                el.child(SharedString::from(format!("{} 评", item.comments_count)))
                            })
                            .child(SharedString::from(short_date(&item.updated_at))),
                    ),
            );
        }
    }

    let left = div()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .min_h_0()
        .border_r_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .child(filter_bar)
        .child(list_scroll);

    let right = if repo.creating_issue {
        render_create_form(store, t, cx)
    } else {
        render_issue_detail(store, t, cx)
    };

    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_row()
        .overflow_hidden()
        .child(left)
        .child(right)
        .into_any_element()
}

fn render_create_form(store: &SessionStore, t: &Palette, cx: &mut Context<SessionStore>) -> Div {
    let repo = &store.github.repo;
    let title_input = repo.issue_title_input.clone();
    let body_input = repo.issue_body_input.clone();
    let busy = repo.write_busy;
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text)
                        .child("新建 Issue"),
                )
                .child(icon_action(
                    "gh-issue-create-cancel",
                    IconName::X,
                    "取消",
                    t.dim,
                    t,
                    cx.listener(|store, _, _, cx| {
                        store.github.repo.creating_issue = false;
                        cx.notify();
                    }),
                )),
        )
        .when_some(title_input, |el, input| {
            el.child(Input::new(&input).small())
        })
        .when_some(body_input, |el, input| {
            el.child(div().min_h(px(160.)).child(Textarea::new(&input).small()))
        })
        .when_some(repo.write_notice.clone(), |el, note| {
            el.child(
                div()
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(note)),
            )
        })
        .child(
            div().flex().items_center().gap_2().child(
                div()
                    .id("gh-issue-create-submit")
                    .px_3()
                    .py_1p5()
                    .rounded(px(RADIUS_CHIP))
                    .bg(t.accent_soft)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover))
                    .on_click(cx.listener(|store, _, window, cx| {
                        store.submit_github_issue(window, cx);
                    }))
                    .child(if busy { "提交中…" } else { "发布 Issue" }),
            ),
        )
}

fn render_issue_detail(store: &SessionStore, t: &Palette, cx: &mut Context<SessionStore>) -> Div {
    let host = super::markdown_body::MdHost::capture(store, cx);
    let repo = &store.github.repo;
    let mut pane = div().flex_1().min_w_0().min_h_0().flex().flex_col();
    if let Some(err) = repo.issue_detail_fault.as_deref() {
        return pane.child(
            div()
                .p_4()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载 Issue 详情失败：{err}"))),
        );
    }
    let Some(issue) = repo.issue_detail.as_ref() else {
        let msg = if repo.issue_detail_loading {
            "正在加载 Issue 详情…"
        } else {
            "选择左侧 Issue 查看详情与评论，或点 + 新建"
        };
        return pane.child(state_hint(msg, t));
    };

    let (icon, color, toggle_label) = match issue.state {
        IssueState::Open => (IconName::CircleDot, t.ok, "关闭"),
        IssueState::Closed => (IconName::CircleCheck, t.syn_keyword, "重开"),
    };
    let url = issue.html_url.clone();
    let header = div()
        .p_3()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .flex_1()
                        .child(Icon::new(icon).with_size(Size::Small).text_color(color))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text)
                                .child(SharedString::from(format!(
                                    "#{} {}",
                                    issue.number, issue.title
                                ))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .when(repo.issue_detail_loading || repo.write_busy, |el| {
                            el.child(spin_icon(
                                SharedString::from("gh-issue-spin"),
                                t.accent,
                                true,
                            ))
                        })
                        .child(
                            div()
                                .id("gh-issue-handoff-ai")
                                .px_2()
                                .py_1()
                                .rounded(px(RADIUS_CHIP))
                                .bg(t.accent_soft)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.hover))
                                .flex()
                                .items_center()
                                .gap_1()
                                .on_click(cx.listener(|store, _, _, cx| {
                                    store.handoff_github_issue_to_ai(cx);
                                }))
                                .child(
                                    Icon::new(IconName::Sparkles)
                                        .with_size(Size::XSmall)
                                        .text_color(t.accent),
                                )
                                .child("交给 AI 处理"),
                        )
                        .child(
                            div()
                                .id("gh-issue-toggle-state")
                                .px_2()
                                .py_1()
                                .rounded(px(RADIUS_CHIP))
                                .border_1()
                                .border_color(t.border_subtle)
                                .text_xs()
                                .text_color(t.dim)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.hover).text_color(t.text))
                                .on_click(cx.listener(|store, _, _, cx| {
                                    store.toggle_github_issue_state(cx);
                                }))
                                .child(toggle_label),
                        )
                        .child(icon_action(
                            "gh-issue-open-browser",
                            IconName::ExternalLink,
                            "在浏览器中打开 Issue",
                            t.dim,
                            t,
                            move |_, _, cx| cx.open_url(&url),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_wrap()
                .text_xs()
                .text_color(t.dim)
                .child(chip(issue.state.label(), color))
                .child(SharedString::from(format!("@{}", issue.author)))
                .child(SharedString::from(short_date(&issue.created_at)))
                .children(issue.labels.iter().map(|l| chip(l.name.clone(), t.accent))),
        );

    let mut scroll = div()
        .id("gh-wb-issue-detail")
        .flex_1()
        .min_h_0()
        .p_3()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scrollbar();

    if !issue.body.trim().is_empty() {
        scroll = scroll.child(
            div()
                .p_3()
                .rounded(px(RADIUS_CONTROL))
                .bg(t.surface_subtle)
                .child(host.render(format!("gh-md-issue-{}", issue.number), &issue.body, t)),
        );
    }

    if !repo.issue_comments.is_empty() {
        let mut comments = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.dim)
                .child(SharedString::from(format!(
                    "评论 ({})",
                    repo.issue_comments.len()
                ))),
        );
        for c in &repo.issue_comments {
            comments = comments.child(
                div()
                    .p_2()
                    .rounded(px(RADIUS_CONTROL))
                    .border_1()
                    .border_color(t.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text)
                                    .child(SharedString::from(format!("@{}", c.author))),
                            )
                            .child(
                                div()
                                    .text_color(t.faint)
                                    .child(SharedString::from(short_date(&c.created_at))),
                            ),
                    )
                    .when(!c.body.trim().is_empty(), |el| {
                        el.child(host.render(format!("gh-md-comment-{}", c.id), &c.body, t))
                    }),
            );
        }
        scroll = scroll.child(comments);
    }

    if let Some(comment_input) = repo.comment_input.clone() {
        scroll = scroll.child(
            div()
                .pt_2()
                .border_t_1()
                .border_color(t.border_subtle)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .min_h(px(72.))
                        .child(Textarea::new(&comment_input).small()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .children(repo.write_notice.clone().map(SharedString::from)),
                        )
                        .child(
                            div()
                                .id("gh-issue-comment-submit")
                                .px_3()
                                .py_1()
                                .rounded(px(RADIUS_CHIP))
                                .bg(t.accent_soft)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(t.hover))
                                .on_click(cx.listener(|store, _, window, cx| {
                                    store.submit_github_comment(window, cx);
                                }))
                                .child("发布评论"),
                        ),
                ),
        );
    }

    pane = pane.child(header).child(scroll);
    pane
}
