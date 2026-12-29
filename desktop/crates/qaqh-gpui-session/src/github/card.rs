//! GitHub 行内胶囊与悬停卡片渲染（遵守 DESIGN-LAW.md Token 与 icon-first 约束）。

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::HoverCard;
use gpui_kit::base::text::{InlineElement, InlineRenderContext};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, Div, FontWeight, Hsla, SharedString,
    Stateful, WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::motion::effective_motion;
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

use super::cache::{request_on_hover, snapshot};
use super::parser::format_duration;
use super::types::{
    ActionConclusion, ActionRunMeta, ActionRunStatus, CommitMeta, GitHubCardData, GitHubKind,
    GitHubRef, IssueStateReason, PullIssueMeta, PullIssueState, ReleaseMeta,
};

pub(super) fn card_visual(
    data: &GitHubCardData,
    t: &Palette,
) -> (IconName, Hsla, &'static str, bool) {
    match data {
        GitHubCardData::PullOrIssue(item) => {
            let (icon, color) =
                pull_issue_visual(item.reference.kind, item.state, item.state_reason, t);
            let label = match (item.reference.kind, item.state, item.state_reason) {
                (GitHubKind::Issue, PullIssueState::Closed, Some(reason)) => reason.label(),
                _ => item.state.label(),
            };
            (icon, color, label, false)
        }
        GitHubCardData::ActionRun(run) => {
            let (icon, color, spin) = action_visual(run.status, run.conclusion, t);
            (icon, color, run.badge_label(), spin)
        }
        GitHubCardData::Commit(_) => (IconName::GitCompare, t.syn_function, "Commit", false),
        GitHubCardData::Release(rel) => {
            let color = if rel.is_draft {
                t.dim
            } else if rel.is_prerelease {
                t.warn
            } else {
                t.ok
            };
            (IconName::PackageCheck, color, rel.badge_label(), false)
        }
    }
}

fn pull_issue_visual(
    kind: GitHubKind,
    state: PullIssueState,
    reason: Option<IssueStateReason>,
    t: &Palette,
) -> (IconName, Hsla) {
    match (kind, state, reason) {
        (GitHubKind::Pull, PullIssueState::Open, _) => (IconName::GitPullRequest, t.ok),
        (GitHubKind::Pull, PullIssueState::Merged, _) => (IconName::GitMerge, t.syn_keyword),
        (GitHubKind::Pull, PullIssueState::Closed, _) => (IconName::GitPullRequestClosed, t.bad),
        (GitHubKind::Pull, PullIssueState::Draft, _) => (IconName::GitPullRequestDraft, t.dim),
        (GitHubKind::Issue, PullIssueState::Open, _) => (IconName::CircleDot, t.ok),
        (
            GitHubKind::Issue,
            PullIssueState::Closed,
            Some(IssueStateReason::NotPlanned | IssueStateReason::Duplicate),
        ) => (IconName::CircleX, t.dim),
        (GitHubKind::Issue, PullIssueState::Merged | PullIssueState::Closed, _) => {
            (IconName::CircleCheck, t.syn_keyword)
        }
        _ => (IconName::CircleDot, t.dim),
    }
}

pub(super) fn action_visual(
    status: ActionRunStatus,
    conclusion: Option<ActionConclusion>,
    t: &Palette,
) -> (IconName, Hsla, bool) {
    match (status, conclusion) {
        (ActionRunStatus::Queued, _) => (IconName::Clock, t.warn, false),
        (ActionRunStatus::InProgress, _) => (IconName::LoaderCircle, t.warn, true),
        (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => {
            (IconName::CircleCheck, t.ok, false)
        }
        (
            ActionRunStatus::Completed,
            Some(
                ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::ActionRequired,
            ),
        ) => (IconName::CircleX, t.bad, false),
        (ActionRunStatus::Completed, Some(ActionConclusion::Cancelled)) => {
            (IconName::CircleStop, t.dim, false)
        }
        _ => (IconName::Circle, t.dim, false),
    }
}

pub fn render_github_pill(
    gh_ref: GitHubRef,
    label: String,
    id_offset: usize,
    context: &InlineRenderContext,
    session: WeakEntity<SessionStore>,
    t: &Palette,
    window: &Window,
    cx: &App,
) -> InlineElement {
    let (ready_data, is_loading) = snapshot(cx, &gh_ref);
    let animate = effective_motion(cx) != MotionLevel::Off;
    let seed = gh_ref.dom_id_seed();

    let lead_icon: AnyElement = if is_loading {
        spin_icon(
            SharedString::from(format!("gh-load-{id_offset}-{seed}")),
            t.dim,
            animate,
        )
    } else if let Some(data) = &ready_data {
        let (icon_name, color, _, spin) = card_visual(data, t);
        if spin && animate {
            spin_icon(
                SharedString::from(format!("gh-run-{id_offset}-{seed}")),
                color,
                true,
            )
        } else {
            Icon::new(icon_name)
                .with_size(Size::XSmall)
                .text_color(color)
                .into_any_element()
        }
    } else {
        Icon::new(IconName::Github)
            .with_size(Size::XSmall)
            .text_color(t.dim)
            .into_any_element()
    };

    let gh_for_hover = gh_ref.clone();
    let gh_for_click = gh_ref.clone();
    let session_for_click = session.clone();
    let session_for_card = session.clone();
    let url_for_browser = gh_ref.url.clone();
    let pill_key = id_offset ^ gh_ref.numeric_hint();
    let metrics = crate::inline_pill::measure(&label, context.font_size(), None, context, window);
    let baseline = metrics.baseline_with_inner_icon(px(2.), window.rem_size() * 0.75);
    let pill = div()
        .id(("md-gh-pill", pill_key))
        .px(px(5.))
        .py(px(1.))
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(metrics.font_size)
        .line_height(metrics.glyph_height())
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .on_hover(move |hovered, _window, cx| {
            if *hovered {
                request_on_hover(gh_for_hover.clone(), session.clone(), cx);
            }
        })
        .on_click(move |_, _, cx| activate_github_ref(&session_for_click, &gh_for_click, cx))
        .child(lead_icon)
        .child(
            div()
                .text_color(t.syn_function)
                .child(SharedString::from(label)),
        )
        .child(browser_escape(
            SharedString::from(format!("md-gh-ext-{pill_key}")),
            url_for_browser,
            t.faint,
        ));

    let hover_card = HoverCard::new(SharedString::from(format!("gh-hover-{id_offset}-{seed}")))
        .anchor(Anchor::TopLeft)
        .open_delay(Duration::from_millis(220))
        .close_delay(Duration::from_millis(260))
        .trigger(pill)
        .when_some(ready_data, |card, data| {
            card.content(move |_, _, cx| render_hover_card(&data, session_for_card.clone(), cx))
        });

    InlineElement::new(hover_card).with_baseline(baseline)
}

pub(super) fn spin_icon(id: SharedString, color: Hsla, animate: bool) -> AnyElement {
    let icon = Icon::new(IconName::LoaderCircle)
        .with_size(Size::XSmall)
        .text_color(color);
    if animate {
        icon.with_animation(
            id,
            Animation::new(Duration::from_millis(900)).repeat(),
            |el, delta| el.rotate(gpui_kit::Radians(delta * std::f32::consts::TAU)),
        )
        .into_any_element()
    } else {
        icon.into_any_element()
    }
}

pub(super) fn status_icon(
    id: SharedString,
    status: ActionRunStatus,
    conclusion: Option<ActionConclusion>,
    animate: bool,
    t: &Palette,
) -> AnyElement {
    let (icon, color, spin) = action_visual(status, conclusion, t);
    if spin {
        spin_icon(id, color, animate)
    } else {
        Icon::new(icon)
            .with_size(Size::XSmall)
            .text_color(color)
            .into_any_element()
    }
}

fn activate_github_ref(session: &WeakEntity<SessionStore>, reference: &GitHubRef, cx: &mut App) {
    let url = reference.url.clone();
    let opened = session
        .update(cx, |store, cx| {
            super::navigate::open_github_ref(store, reference, cx)
        })
        .unwrap_or(false);
    if !opened {
        cx.open_url(&url);
    }
}

fn browser_escape(id: SharedString, url: String, color: Hsla) -> AnyElement {
    div()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .tooltip(|window, cx| Tooltip::new("在浏览器中打开").build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.open_url(&url);
        })
        .child(
            Icon::new(IconName::ExternalLink)
                .with_size(Size::XSmall)
                .text_color(color),
        )
        .into_any_element()
}

fn render_hover_card(
    data: &GitHubCardData,
    session: WeakEntity<SessionStore>,
    cx: &App,
) -> Stateful<Div> {
    let t = *cx.colors();
    let reference = data.reference();
    let seed = reference.dom_id_seed();
    let (badge_icon, badge_color, badge_label, _) = card_visual(data, &t);

    let mut card = div()
        .id(SharedString::from(format!("gh-card-{seed}")))
        .w(px(360.))
        .max_w(px(400.))
        .p_3()
        .rounded(px(RADIUS_POPOVER))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .shadow(shadow_popover(&t))
        .flex()
        .flex_col()
        .gap_2()
        .child(card_header(
            reference,
            session,
            &seed,
            badge_icon,
            badge_color,
            badge_label,
            &t,
        ));

    card = match data {
        GitHubCardData::PullOrIssue(meta) => render_pull_issue_body(card, meta, &t),
        GitHubCardData::ActionRun(meta) => render_action_body(card, meta, &t),
        GitHubCardData::Commit(meta) => render_commit_body(card, meta, &t),
        GitHubCardData::Release(meta) => render_release_body(card, meta, &t),
    };

    card
}

fn card_header(
    reference: &GitHubRef,
    session: WeakEntity<SessionStore>,
    seed: &str,
    badge_icon: IconName,
    badge_color: Hsla,
    badge_label: &'static str,
    t: &Palette,
) -> Div {
    let gh_for_click = reference.clone();
    let ext_url = reference.url.clone();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .id(SharedString::from(format!("gh-card-link-{seed}")))
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .on_click(move |_, _, cx| activate_github_ref(&session, &gh_for_click, cx))
                .child(
                    Icon::new(IconName::Github)
                        .with_size(Size::XSmall)
                        .text_color(t.text),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.syn_function)
                        .child(SharedString::from(reference.full_label())),
                ),
        )
        .child(browser_escape(
            SharedString::from(format!("gh-card-ext-{seed}")),
            ext_url,
            t.dim,
        ))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(1.))
                .rounded_full()
                .bg(soft(badge_color, 0.14))
                .border_1()
                .border_color(soft(badge_color, 0.28))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(badge_color)
                .child(
                    Icon::new(badge_icon)
                        .with_size(Size::XSmall)
                        .text_color(badge_color),
                )
                .child(badge_label),
        )
}

fn render_pull_issue_body(
    mut card: Stateful<Div>,
    meta: &PullIssueMeta,
    t: &Palette,
) -> Stateful<Div> {
    card = card.child(card_title(meta.title.clone(), t));

    let mut rows = div().flex().flex_col().gap_1();
    let mut has_rows = false;
    if let Some((head, base)) = &meta.branch {
        has_rows = true;
        rows = rows.child(meta_row(
            "Branch",
            mono_text(format!("{head} → {base}"), t.text),
            t,
        ));
    }
    if let Some(author) = &meta.author {
        has_rows = true;
        rows = rows.child(meta_row(
            "Author",
            plain_text(format!("@{author}"), t.text),
            t,
        ));
    }
    if let Some(comments) = meta.comments.filter(|&c| c > 0) {
        has_rows = true;
        rows = rows.child(meta_row(
            "Discuss",
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(t.dim)
                .child(
                    Icon::new(IconName::MessageSquare)
                        .with_size(Size::XSmall)
                        .text_color(t.faint),
                )
                .child(SharedString::from(format!("{comments}"))),
            t,
        ));
    }
    if !meta.labels.is_empty() {
        has_rows = true;
        let chips = meta.labels.iter().map(|label| {
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(RADIUS_CHIP))
                .bg(t.surface_subtle)
                .border_1()
                .border_color(t.border_subtle)
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(label.clone()))
        });
        rows = rows.child(meta_row(
            "Labels",
            div().flex().flex_wrap().gap_1().children(chips),
            t,
        ));
    }
    if has_rows {
        card = card.child(rows);
    }

    if let Some(summary) = &meta.summary {
        card = card.child(summary_block(summary, t));
    }
    card
}

fn render_action_body(mut card: Stateful<Div>, meta: &ActionRunMeta, t: &Palette) -> Stateful<Div> {
    let title = match meta.run_number {
        Some(num) => format!("{} #{num} · {}", meta.workflow_name, meta.display_title),
        None => format!("{} · {}", meta.workflow_name, meta.display_title),
    };
    card = card.child(card_title(title, t));

    let mut rows = div().flex().flex_col().gap_1();
    if let Some(job) = &meta.job_name {
        rows = rows.child(meta_row("Job", plain_text(job.clone(), t.text), t));
    }
    if let Some(step) = &meta.failed_step {
        rows = rows.child(meta_row(
            "Failed",
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.bad)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .with_size(Size::XSmall)
                        .text_color(t.bad),
                )
                .child(SharedString::from(step.clone())),
            t,
        ));
    }
    if let Some(branch) = &meta.branch {
        let label = match &meta.head_sha_short {
            Some(sha) => format!("{branch} @ {sha}"),
            None => branch.clone(),
        };
        rows = rows.child(meta_row("Ref", mono_text(label, t.text), t));
    }
    if let Some(event) = &meta.event {
        rows = rows.child(meta_row("Event", plain_text(event.clone(), t.dim), t));
    }
    if let Some(secs) = meta.duration_secs {
        rows = rows.child(meta_row("Time", mono_text(format_duration(secs), t.dim), t));
    }
    if let Some(actor) = &meta.actor {
        rows = rows.child(meta_row(
            "Actor",
            plain_text(format!("@{actor}"), t.text),
            t,
        ));
    }
    card.child(rows)
}

fn render_commit_body(mut card: Stateful<Div>, meta: &CommitMeta, t: &Palette) -> Stateful<Div> {
    card = card.child(card_title(meta.subject.clone(), t));

    let mut rows = div().flex().flex_col().gap_1();
    rows = rows.child(meta_row(
        "SHA",
        mono_text(meta.short_sha.clone(), t.text),
        t,
    ));
    if let Some(author) = &meta.author {
        rows = rows.child(meta_row(
            "Author",
            plain_text(format!("@{author}"), t.text),
            t,
        ));
    }
    if let Some(date) = &meta.committed_at {
        rows = rows.child(meta_row("Date", mono_text(date.clone(), t.dim), t));
    }
    if meta.additions.is_some() || meta.deletions.is_some() || meta.files_changed.is_some() {
        let mut stats = div()
            .flex()
            .items_center()
            .gap_2()
            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
            .text_xs();
        if let Some(add) = meta.additions {
            stats = stats.child(
                div()
                    .text_color(t.ok)
                    .child(SharedString::from(format!("+{add}"))),
            );
        }
        if let Some(del) = meta.deletions {
            stats = stats.child(
                div()
                    .text_color(t.bad)
                    .child(SharedString::from(format!("-{del}"))),
            );
        }
        if let Some(files) = meta.files_changed {
            stats = stats.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(t.dim)
                    .child(
                        Icon::new(IconName::FileDiff)
                            .with_size(Size::XSmall)
                            .text_color(t.faint),
                    )
                    .child(SharedString::from(format!("{files}"))),
            );
        }
        rows = rows.child(meta_row("Stats", stats, t));
    }
    card.child(rows)
}

fn render_release_body(mut card: Stateful<Div>, meta: &ReleaseMeta, t: &Palette) -> Stateful<Div> {
    card = card.child(card_title(meta.title.clone(), t));

    let mut rows = div().flex().flex_col().gap_1();
    rows = rows.child(meta_row("Tag", mono_text(meta.tag_name.clone(), t.text), t));
    if let Some(author) = &meta.author {
        rows = rows.child(meta_row(
            "Author",
            plain_text(format!("@{author}"), t.text),
            t,
        ));
    }
    if let Some(date) = &meta.published_at {
        rows = rows.child(meta_row("Date", mono_text(date.clone(), t.dim), t));
    }
    card = card.child(rows);

    if let Some(summary) = &meta.summary {
        card = card.child(summary_block(summary, t));
    }
    card
}

fn card_title(title: String, t: &Palette) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.text)
        .child(SharedString::from(title))
}

fn plain_text(text: String, color: Hsla) -> Div {
    div()
        .text_xs()
        .text_color(color)
        .child(SharedString::from(text))
}

fn mono_text(text: String, color: Hsla) -> Div {
    div()
        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
        .text_xs()
        .text_color(color)
        .child(SharedString::from(text))
}

fn summary_block(summary: &str, t: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().h(px(1.)).w_full().bg(t.border_subtle))
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(summary.to_owned())),
        )
}

fn meta_row(label: &'static str, value: impl IntoElement, t: &Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(px(52.))
                .flex_shrink_0()
                .text_xs()
                .text_color(t.faint)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}
