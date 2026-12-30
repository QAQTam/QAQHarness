//! 全屏 GitHub 工作台的 PRs 与 Releases 分栏视图（严格遵守 DESIGN-LAW.md Token 与 4px 网格）。

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, div, px};
use qaqh_github::types::{PullDetail, PullFile, PullFilter, PullReview, PullState, ReviewState};
use qaqh_gpui_kit::fonts::mono_font_family;
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::card::spin_icon;

const SIDEBAR_WIDTH: f32 = 260.0;

pub(super) fn chip(label: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_1p5()
        .py_0p5()
        .rounded(px(RADIUS_CHIP))
        .bg(soft(color, 0.14))
        .text_xs()
        .text_color(color)
        .flex_shrink_0()
        .child(label.into())
}

pub(super) fn icon_action(
    id: impl Into<SharedString>,
    icon: IconName,
    tip: impl Into<SharedString>,
    color: Hsla,
    t: &Palette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let tip = tip.into();
    div()
        .id(id.into())
        .size(px(24.))
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(on_click)
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .into_any_element()
}

pub(super) fn state_hint(text: impl Into<SharedString>, t: &Palette) -> Div {
    div().p_4().text_xs().text_color(t.dim).child(text.into())
}

pub(super) fn short_date(raw: &str) -> String {
    raw.chars().take(10).collect()
}

fn pull_visual(state: PullState, t: &Palette) -> (IconName, Hsla, &'static str) {
    match state {
        PullState::Open => (IconName::GitPullRequest, t.ok, "Open"),
        PullState::Draft => (IconName::GitPullRequestDraft, t.dim, "Draft"),
        PullState::Merged => (IconName::GitMerge, t.syn_keyword, "Merged"),
        PullState::Closed => (IconName::GitPullRequestClosed, t.bad, "Closed"),
    }
}

fn review_color(state: ReviewState, t: &Palette) -> Hsla {
    match state {
        ReviewState::Approved => t.ok,
        ReviewState::ChangesRequested => t.bad,
        ReviewState::Commented => t.accent,
        ReviewState::Dismissed | ReviewState::Pending | ReviewState::Unknown => t.dim,
    }
}

pub(super) fn render_pulls_tab(
    store: &SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let host = super::markdown_body::MdHost::capture(store, cx);
    let repo = &store.github.repo;
    let active_filter = repo.pull_filter;
    let filter_bar = div()
        .px_2()
        .py_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .gap_1()
        .children(
            [PullFilter::Open, PullFilter::Closed, PullFilter::All]
                .into_iter()
                .map(|filter| {
                    let active = active_filter == filter;
                    div()
                        .id(SharedString::from(format!(
                            "gh-pr-filter-{}",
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
                            store.set_github_pull_filter(filter, cx);
                        }))
                        .child(filter.label())
                }),
        );

    let mut list_scroll = div()
        .id("gh-wb-pulls-list")
        .flex_1()
        .min_h_0()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .overflow_y_scrollbar();

    if let Some(err) = repo.pulls_fault.as_deref() {
        list_scroll = list_scroll.child(
            div()
                .p_2()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载失败：{err}"))),
        );
    } else if repo.pulls_loading && repo.pulls.is_empty() {
        list_scroll = list_scroll.child(state_hint("正在加载 PR 列表…", t));
    } else if repo.pulls.is_empty() {
        list_scroll = list_scroll.child(state_hint("当前筛选下没有 PR", t));
    } else {
        for pr in &repo.pulls {
            let num = pr.number;
            let active = repo.selected_pull == Some(num);
            let (icon, color, _) = pull_visual(pr.state, t);
            list_scroll = list_scroll.child(
                div()
                    .id(SharedString::from(format!("gh-wb-pr-row-{num}")))
                    .p_2()
                    .rounded(px(RADIUS_CHIP))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(active, |el| el.bg(t.accent_soft))
                    .when(!active, |el| el.hover(|s| s.bg(t.hover)))
                    .on_click(cx.listener(move |store, _, _, cx| {
                        store.select_github_pull(num, cx);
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
                                    .child(SharedString::from(pr.title.clone())),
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
                            .child(SharedString::from(format!("@{}", pr.author)))
                            .child(SharedString::from(short_date(&pr.updated_at))),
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

    let right = render_pull_detail(
        repo.pull_detail.as_ref(),
        &repo.pull_files,
        &repo.pull_reviews,
        repo.pull_detail_loading,
        repo.pull_detail_fault.as_deref(),
        &host,
        t,
        cx,
    );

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

fn render_pull_detail(
    detail: Option<&PullDetail>,
    files: &[PullFile],
    reviews: &[PullReview],
    loading: bool,
    fault: Option<&str>,
    host: &super::markdown_body::MdHost,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let mut pane = div().flex_1().min_w_0().min_h_0().flex().flex_col();
    if let Some(err) = fault {
        return pane.child(
            div()
                .p_4()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("加载 PR 详情失败：{err}"))),
        );
    }
    let Some(pr) = detail else {
        let msg = if loading {
            "正在加载 PR 详情…"
        } else {
            "选择左侧 PR 查看改动文件与 Review"
        };
        return pane.child(state_hint(msg, t));
    };

    let (icon, color, label) = pull_visual(pr.state, t);
    let url = pr.html_url.clone();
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
                                .child(SharedString::from(format!("#{} {}", pr.number, pr.title))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .when(loading, |el| {
                            el.child(spin_icon(SharedString::from("gh-pr-spin"), t.accent, true))
                        })
                        .child(
                            div()
                                .id("gh-pr-review-ai")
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
                                    store.handoff_github_pull_to_ai(cx);
                                }))
                                .child(
                                    Icon::new(IconName::Sparkles)
                                        .with_size(Size::XSmall)
                                        .text_color(t.accent),
                                )
                                .child("开 Review 会话"),
                        )
                        .child(icon_action(
                            "gh-pr-open-browser",
                            IconName::ExternalLink,
                            "在浏览器中打开 PR",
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
                .gap_2()
                .flex_wrap()
                .text_xs()
                .text_color(t.dim)
                .child(chip(label, color))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .child(SharedString::from(format!(
                            "{} → {}",
                            pr.head_ref, pr.base_ref
                        ))),
                )
                .child(SharedString::from(format!("@{}", pr.author)))
                .child(
                    div()
                        .text_color(t.ok)
                        .child(SharedString::from(format!("+{}", pr.additions))),
                )
                .child(
                    div()
                        .text_color(t.bad)
                        .child(SharedString::from(format!("-{}", pr.deletions))),
                )
                .child(SharedString::from(format!("{} 文件", pr.changed_files))),
        );

    let mut scroll = div()
        .id("gh-wb-pr-detail")
        .flex_1()
        .min_h_0()
        .p_3()
        .flex()
        .flex_col()
        .gap_3()
        .overflow_y_scrollbar();

    if !pr.body.trim().is_empty() {
        scroll = scroll.child(
            div()
                .p_3()
                .rounded(px(RADIUS_CONTROL))
                .bg(t.surface_subtle)
                .child(host.render(format!("gh-md-pr-{}", pr.number), &pr.body, t)),
        );
    }

    if !reviews.is_empty() {
        let mut box_el = div().flex().flex_col().gap_1p5().child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.dim)
                .child(SharedString::from(format!("Reviews ({})", reviews.len()))),
        );
        for r in reviews {
            let color = review_color(r.state, t);
            box_el = box_el.child(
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
                                    .child(SharedString::from(format!("@{}", r.author))),
                            )
                            .child(chip(r.state.label(), color)),
                    )
                    .when(!r.body.trim().is_empty(), |el| {
                        el.child(host.render(format!("gh-md-review-{}", r.id), &r.body, t))
                    }),
            );
        }
        scroll = scroll.child(box_el);
    }

    if !files.is_empty() {
        let mut files_el = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.dim)
                .child(SharedString::from(format!("变更文件 ({})", files.len()))),
        );
        for f in files {
            let mut card = div()
                .rounded(px(RADIUS_CONTROL))
                .border_1()
                .border_color(t.border_subtle)
                .overflow_hidden()
                .child(
                    div()
                        .px_2()
                        .py_1p5()
                        .bg(t.surface_subtle)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            Icon::new(IconName::FileDiff)
                                .with_size(Size::XSmall)
                                .text_color(t.dim),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(mono_font_family())
                                .text_color(t.text)
                                .child(SharedString::from(f.filename.clone())),
                        )
                        .child(chip(f.status.clone(), t.dim))
                        .child(
                            div()
                                .text_color(t.ok)
                                .child(SharedString::from(format!("+{}", f.additions))),
                        )
                        .child(
                            div()
                                .text_color(t.bad)
                                .child(SharedString::from(format!("-{}", f.deletions))),
                        ),
                );
            if let Some(patch) = f.patch.as_deref() {
                let mut diff_box = div()
                    .p_1p5()
                    .font_family(mono_font_family())
                    .text_xs()
                    .flex()
                    .flex_col();
                for line in patch.lines().take(60) {
                    let (fg, bg) = if line.starts_with("@@") {
                        (t.accent, Some(soft(t.accent, 0.06)))
                    } else if line.starts_with('+') {
                        (t.ok, Some(soft(t.ok, 0.08)))
                    } else if line.starts_with('-') {
                        (t.bad, Some(soft(t.bad, 0.08)))
                    } else {
                        (t.dim, None)
                    };
                    diff_box = diff_box.child(
                        div()
                            .px_1()
                            .text_color(fg)
                            .when_some(bg, |el, c| el.bg(c))
                            .child(SharedString::from(line.to_owned())),
                    );
                }
                card = card.child(diff_box);
            }
            files_el = files_el.child(card);
        }
        scroll = scroll.child(files_el);
    }

    pane = pane.child(header).child(scroll);
    pane
}
