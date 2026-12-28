//! Overview `Git` 页签顶部的紧凑 GitHub PR/CI 关联条（DESIGN-LAW icon-first & ≤28px 行高）。

use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Div, FontWeight, Hsla, SharedString, Stateful, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::motion::{effective_motion, spring_chevron};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::cache::snapshot;
use super::card::card_visual;
use super::parser::format_duration;
use super::runner::GhAuthStatus;
use super::types::{
    ActionConclusion, ActionRunStatus, GitHubCardData, GitHubRef, PullIssueState,
};

const LOGIN_CMD: &str = "gh auth login --hostname github.com";

pub fn render(
    store: &mut SessionStore,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Option<Div> {
    store.scan_github_refs_if_needed();
    if store.github.refs.is_empty() {
        return None;
    }

    let expanded = store.github.is_expanded();
    let total = store.github.refs.len();
    let mut worst_rank = 0u8;
    let mut worst_color = t.dim;
    let mut any_loading = false;

    let mut rows_data: Vec<(GitHubRef, Option<GitHubCardData>, bool)> = Vec::with_capacity(total);
    for gh_ref in &store.github.refs {
        let (data, loading) = snapshot(cx, gh_ref);
        if loading {
            any_loading = true;
        }
        if let Some(ref card) = data {
            let (rank, color) = status_severity(card, t);
            if rank > worst_rank {
                worst_rank = rank;
                worst_color = color;
            }
        }
        rows_data.push((gh_ref.clone(), data, loading));
    }

    let animate = effective_motion(cx) != MotionLevel::Off;
    let header = div()
        .h(px(28.))
        .px_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .id("gh-panel-toggle")
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .on_click(cx.listener(|store, _, _, cx| {
                    store.github.toggle_expanded();
                    cx.notify();
                }))
                .child(spring_chevron("gh-panel-chevron", expanded, t.dim, animate))
                .child(
                    Icon::new(IconName::Github)
                        .with_size(Size::XSmall)
                        .text_color(t.text),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text)
                        .child("GitHub"),
                )
                .child(
                    div()
                        .px_1p5()
                        .rounded_full()
                        .bg(t.surface_subtle)
                        .border_1()
                        .border_color(t.border_subtle)
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(format!("{total}"))),
                )
                .when(worst_rank > 0, |el| {
                    el.child(div().size(px(6.)).rounded_full().bg(worst_color))
                }),
        )
        .child(
            div()
                .id("gh-panel-refresh")
                .size(px(22.))
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.hover))
                .tooltip(|window, cx| Tooltip::new("刷新 GitHub 状态").build(window, cx))
                .on_click(cx.listener(|store, _, _, cx| {
                    store.refresh_github_refs(cx);
                }))
                .child(
                    Icon::new(IconName::RefreshCw)
                        .with_size(Size::XSmall)
                        .text_color(if any_loading { t.accent } else { t.dim }),
                ),
        );

    let mut panel = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .px_2()
        .py_1()
        .gap_1()
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle)
        .child(header);

    if let Some(auth_banner) = render_auth_notice(store.github.auth_status.as_ref(), t) {
        panel = panel.child(auth_banner);
    }

    if expanded {
        let mut list = div().flex().flex_col().gap_0p5();
        for (gh_ref, data, loading) in rows_data {
            list = list.child(render_compact_row(gh_ref, data, loading, t, cx));
        }
        panel = panel.child(list);
    }

    Some(panel)
}

pub(super) fn render_auth_notice(status: Option<&GhAuthStatus>, t: &Palette) -> Option<Div> {
    let (icon, message, copy_cmd) = match status? {
        GhAuthStatus::Ready => return None,
        GhAuthStatus::MissingTool => (
            IconName::TriangleAlert,
            "未检测到 gh CLI".to_owned(),
            None,
        ),
        GhAuthStatus::Unauthenticated(_) => (
            IconName::KeyRound,
            format!("未登录：{LOGIN_CMD}"),
            Some(LOGIN_CMD),
        ),
        GhAuthStatus::Unavailable(reason) => {
            (IconName::CircleAlert, reason.clone(), None)
        }
    };

    Some(
        div()
            .px_2()
            .py_1()
            .rounded(px(RADIUS_CONTROL))
            .bg(soft(t.warn, 0.10))
            .border_1()
            .border_color(soft(t.warn, 0.28))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .child(Icon::new(icon).with_size(Size::XSmall).text_color(t.warn))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.warn)
                            .child(SharedString::from(message)),
                    ),
            )
            .when_some(copy_cmd, |el, cmd| {
                el.child(
                    div()
                        .id("gh-copy-login-cmd")
                        .size(px(20.))
                        .flex_shrink_0()
                        .rounded(px(RADIUS_CHIP))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(soft(t.warn, 0.20)))
                        .tooltip(|window, cx| Tooltip::new("复制登录命令").build(window, cx))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_owned()));
                        })
                        .child(Icon::new(IconName::Copy).with_size(Size::XSmall).text_color(t.warn)),
                )
            }),
    )
}

fn render_compact_row(
    gh_ref: GitHubRef,
    data: Option<GitHubCardData>,
    loading: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Stateful<Div> {
    let seed = gh_ref.dom_id_seed();
    let short_label = gh_ref.short_label();
    let url_open = gh_ref.url.clone();
    let gh_for_dismiss = gh_ref.clone();

    let (lead_icon, title_text, badge, tooltip_text): (AnyElement, String, Option<(&'static str, Hsla)>, String) =
        if let Some(ref card) = data {
            let (icon_name, color, label, _) = card_visual(card, t);
            let title = row_title(card);
            let tip = row_tooltip(card);
            (
                Icon::new(icon_name)
                    .with_size(Size::XSmall)
                    .text_color(color)
                    .into_any_element(),
                title,
                Some((label, color)),
                tip,
            )
        } else if loading {
            (
                Icon::new(IconName::LoaderCircle)
                    .with_size(Size::XSmall)
                    .text_color(t.dim)
                    .into_any_element(),
                "加载中…".to_owned(),
                None,
                gh_ref.full_label(),
            )
        } else {
            (
                Icon::new(IconName::Github)
                    .with_size(Size::XSmall)
                    .text_color(t.dim)
                    .into_any_element(),
                gh_ref.full_label(),
                None,
                gh_ref.url.clone(),
            )
        };

    div()
        .id(SharedString::from(format!("gh-row-{seed}")))
        .group("gh-row")
        .h(px(26.))
        .px_2()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .hover(|s| s.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(SharedString::from(tooltip_text.clone())).build(window, cx))
        .on_click(move |_, _, cx| cx.open_url(&url_open))
        .child(lead_icon)
        .child(
            div()
                .flex_shrink_0()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(short_label)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(t.text)
                .child(SharedString::from(title_text)),
        )
        .when_some(badge, |el, (label, color)| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .rounded_full()
                    .bg(soft(color, 0.14))
                    .text_xs()
                    .text_color(color)
                    .child(label),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("gh-row-dismiss-{seed}")))
                .size(px(18.))
                .flex_shrink_0()
                .rounded(px(RADIUS_CHIP))
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.0)
                .group_hover("gh-row", |s| s.opacity(1.0))
                .hover(|s| s.bg(t.btn))
                .tooltip(|window, cx| Tooltip::new("从此会话移除").build(window, cx))
                .on_click(cx.listener(move |store, _, _, cx| {
                    cx.stop_propagation();
                    store.github.dismiss(&gh_for_dismiss);
                    cx.notify();
                }))
                .child(Icon::new(IconName::X).with_size(Size::XSmall).text_color(t.faint)),
        )
}

fn status_severity(data: &GitHubCardData, t: &Palette) -> (u8, Hsla) {
    match data {
        GitHubCardData::ActionRun(run) => match (run.status, run.conclusion) {
            (
                ActionRunStatus::Completed,
                Some(ActionConclusion::Failure | ActionConclusion::TimedOut | ActionConclusion::ActionRequired),
            ) => (3, t.bad),
            (ActionRunStatus::Queued | ActionRunStatus::InProgress, _) => (2, t.warn),
            (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => (1, t.ok),
            _ => (0, t.dim),
        },
        GitHubCardData::PullOrIssue(item) => match item.state {
            PullIssueState::Open => (1, t.ok),
            PullIssueState::Merged => (1, t.syn_keyword),
            PullIssueState::Closed => (1, t.bad),
            PullIssueState::Draft => (0, t.dim),
        },
        GitHubCardData::Commit(_) | GitHubCardData::Release(_) => (0, t.dim),
    }
}

fn row_title(data: &GitHubCardData) -> String {
    match data {
        GitHubCardData::PullOrIssue(m) => m.title.clone(),
        GitHubCardData::ActionRun(m) => m
            .failed_step
            .as_deref()
            .map(|step| format!("{} · {}", m.workflow_name, step))
            .unwrap_or_else(|| m.display_title.clone()),
        GitHubCardData::Commit(m) => m.subject.clone(),
        GitHubCardData::Release(m) => m.title.clone(),
    }
}

fn row_tooltip(data: &GitHubCardData) -> String {
    match data {
        GitHubCardData::PullOrIssue(m) => {
            let mut parts = vec![m.title.clone()];
            if let Some((head, base)) = &m.branch {
                parts.push(format!("{head} → {base}"));
            }
            if let Some(author) = &m.author {
                parts.push(format!("@{author}"));
            }
            parts.join(" · ")
        }
        GitHubCardData::ActionRun(m) => {
            let mut parts = vec![format!("{} · {}", m.workflow_name, m.badge_label())];
            if let Some(job) = &m.job_name {
                parts.push(job.clone());
            }
            if let Some(step) = &m.failed_step {
                parts.push(format!("失败步骤: {step}"));
            }
            if let Some(secs) = m.duration_secs {
                parts.push(format_duration(secs));
            }
            parts.join(" · ")
        }
        GitHubCardData::Commit(m) => {
            let mut parts = vec![format!("{} {}", m.short_sha, m.subject)];
            if let (Some(a), Some(d)) = (m.additions, m.deletions) {
                parts.push(format!("+{a} -{d}"));
            }
            parts.join(" · ")
        }
        GitHubCardData::Release(m) => {
            let mut parts = vec![format!("{} ({})", m.title, m.badge_label())];
            if let Some(date) = &m.published_at {
                parts.push(date.clone());
            }
            parts.join(" · ")
        }
    }
}
