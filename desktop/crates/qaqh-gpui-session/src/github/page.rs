//! 当前工作树的 GitHub 单页：PR 与这条 SHA 的检查。入口在 TitleBar 右侧 GitHub 标，画在独立抽屉里。点行选中，不打开浏览器。

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, ClipboardItem, Context, Div, FontWeight, Hsla, SharedString, div, px};

use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::card::action_visual;
use super::parser::format_duration;
use super::pulse::{CheckPulse, JobPulse, PulseSnapshot, ReviewDecision, RunDetail};
use super::runner::GhAuthStatus;

const LOGIN_CMD: &str = "gh auth login --hostname github.com";

pub fn render(
    store: &mut SessionStore,
    card_width: f32,
    wrap: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let mut column = div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .overflow_hidden();

    if let Some(notice) = render_auth_notice(store.github.auth_status.as_ref(), t) {
        column = column.child(div().px_2().pt_2().child(notice));
    }

    if !matches!(store.github.auth_status, Some(GhAuthStatus::Ready)) {
        if store.github.auth_status.is_none() {
            column = column.child(message("正在确认 gh 登录…", t));
        }
        return column;
    }

    if let Some(fault) = store.github.pulse.fault.clone()
        && store.github.pulse.snapshot.is_none()
    {
        return column.child(message(&fault.message(), t));
    }

    if store.git_state.status.is_none() && store.github.pulse.snapshot.is_none() {
        let text = store
            .git_state
            .status_error
            .as_deref()
            .unwrap_or("正在读取工作区…");
        return column.child(message(text, t));
    }

    let Some(snapshot) = store.github.pulse.snapshot.clone() else {
        return column.child(message("正在读取 GitHub…", t));
    };

    let age = store.github.pulse.fetched_at.map(age_label);
    let refreshing = store.github.pulse.fetching;
    let fault = store.github.pulse.fault.clone();
    let selected = store.github.pulse.selected;
    let detail = store.github.pulse.detail.clone();
    let detail_loading = store.github.pulse.detail_loading;
    let detail_fault = store.github.pulse.detail_fault.clone();

    column = column.child(identity_bar(&snapshot, age.as_deref(), refreshing, t, cx));
    if let Some(fault) = fault {
        column = column.child(
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(format!("刷新失败：{}", fault.message()))),
        );
    }

    let split = card_width >= 480.0;
    let list = check_list(&snapshot, selected, split, t, cx);
    let detail_pane = detail_pane(
        &snapshot,
        selected,
        detail.as_ref(),
        detail_loading,
        detail_fault.as_deref(),
        wrap,
        split,
        t,
    );
    let body = if split {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_row()
            .child(list)
            .child(detail_pane)
    } else {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(list)
            .child(detail_pane)
    };
    column.child(body)
}

fn identity_bar(
    snapshot: &PulseSnapshot,
    age: Option<&str>,
    refreshing: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let repo_url = snapshot.repo.url.clone();
    let tip = identity_tip(snapshot);
    let sha = snapshot
        .head_sha
        .as_deref()
        .map(|sha| sha.chars().take(7).collect::<String>());
    let pr_label = snapshot.pull.as_ref().map(|pull| {
        if pull.is_draft {
            format!("Draft #{}", pull.number)
        } else {
            format!("#{}", pull.number)
        }
    });
    let review = snapshot.pull.as_ref().and_then(|pull| pull.review.clone());

    div()
        .h(px(28.))
        .px_2()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .bg(t.surface_subtle)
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
                .text_color(t.text)
                .child(SharedString::from(snapshot.repo.name_with_owner.clone())),
        )
        .child(
            div()
                .id("gh-pulse-branch")
                .flex_shrink_0()
                .text_xs()
                .text_color(t.dim)
                .tooltip(move |window, cx| {
                    Tooltip::new(SharedString::from(tip.clone())).build(window, cx)
                })
                .child(SharedString::from(branch_label(snapshot))),
        )
        .when_some(pr_label, |row, label| row.child(meta_chip(label, t.accent)))
        .when_some(review, |row, review| {
            let color = review_color(&review, t);
            row.child(meta_chip(review.label().to_owned(), color))
        })
        .when_some(sha, |row, sha| {
            row.child(
                div()
                    .flex_shrink_0()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(sha)),
            )
        })
        .children(age.map(|label| {
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(t.faint)
                .child(SharedString::from(label.to_owned()))
        }))
        .child(div().flex_1())
        .child(icon_button(
            "gh-pulse-refresh",
            IconName::RefreshCw,
            "刷新 GitHub",
            if refreshing { t.accent } else { t.dim },
            t,
            cx.listener(|store, _, _, cx| {
                store.refresh_github_pulse(cx);
            }),
        ))
        .child(icon_button(
            "gh-pulse-open-repo",
            IconName::ExternalLink,
            "在浏览器中打开",
            t.dim,
            t,
            move |_, _, cx| cx.open_url(&repo_url),
        ))
}

fn check_list(
    snapshot: &PulseSnapshot,
    selected: Option<u64>,
    split: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let mut list = div()
        .id("gh-pulse-checks")
        .when(split, |el| el.flex_1())
        .when(!split, |el| el.max_h(px(220.)).flex_shrink_0())
        .min_h_0()
        .min_w_0()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .overflow_y_scrollbar();
    if snapshot.checks.is_empty() {
        let text = if snapshot.head_sha.is_none() {
            "没有 HEAD 提交"
        } else {
            "这条 SHA 没有检查"
        };
        return list.child(message(text, t)).into_any_element();
    }
    for check in &snapshot.checks {
        list = list.child(check_row(check, selected == Some(check.id), t, cx));
    }
    list.into_any_element()
}

fn check_row(
    check: &CheckPulse,
    active: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let (icon, color, _) = action_visual(check.status, check.conclusion, t);
    let run_id = check.id;
    let url = check.url.clone();
    let duration = check.duration_secs.map(format_duration);
    div()
        .id(SharedString::from(format!("gh-pulse-check-{run_id}")))
        .h(px(26.))
        .px_2()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .when(active, |row| row.bg(t.accent_soft))
        .when(!active, |row| row.hover(|style| style.bg(t.hover)))
        .on_click(cx.listener(move |store, _, _, cx| {
            store.select_github_check(run_id, cx);
        }))
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(t.text)
                .child(SharedString::from(check.name.clone())),
        )
        .children(duration.map(|label| {
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(label))
        }))
        .child(meta_chip(check.badge().to_owned(), color))
        .child(icon_button(
            SharedString::from(format!("gh-pulse-open-{run_id}")),
            IconName::ExternalLink,
            "在浏览器中打开",
            t.faint,
            t,
            move |_, _, cx| {
                cx.stop_propagation();
                cx.open_url(&url);
            },
        ))
        .into_any_element()
}

fn detail_pane(
    snapshot: &PulseSnapshot,
    selected: Option<u64>,
    detail: Option<&RunDetail>,
    loading: bool,
    fault: Option<&str>,
    wrap: bool,
    split: bool,
    t: &Palette,
) -> Div {
    let mut pane = div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .when(split, |pane| {
            pane.border_l_1().border_color(t.border_subtle)
        });
    let Some(id) = selected else {
        let text = if snapshot.checks.is_empty() {
            "没有可选的检查"
        } else {
            "选择一条检查"
        };
        return pane.child(message(text, t));
    };
    let Some(check) = snapshot.checks.iter().find(|check| check.id == id) else {
        return pane.child(message("选择一条检查", t));
    };
    let url = check.url.clone();
    pane = pane.child(
        div()
            .h(px(28.))
            .px_2()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1p5()
            .border_b_1()
            .border_color(t.border_subtle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text)
                    .child(SharedString::from(check.name.clone())),
            )
            .child(icon_button(
                "gh-pulse-open-run",
                IconName::ExternalLink,
                "在浏览器中打开",
                t.dim,
                t,
                move |_, _, cx| cx.open_url(&url),
            )),
    );
    if loading && detail.is_none() {
        return pane.child(message("正在读取 job…", t));
    }
    if let Some(fault) = fault
        && detail.is_none()
    {
        return pane.child(message(fault, t));
    }
    let Some(detail) = detail else {
        return pane.child(message("正在读取 job…", t));
    };
    if let Some(step) = &detail.failed_step {
        pane = pane.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.bad)
                .child(SharedString::from(step.clone())),
        );
    }
    let mut jobs = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap_0p5()
        .px_1()
        .py_1();
    if detail.jobs.is_empty() {
        jobs = jobs.child(message("没有 job", t));
    }
    for (index, job) in detail.jobs.iter().enumerate() {
        jobs = jobs.child(job_row(index, job, t));
    }
    pane = pane.child(jobs);
    let log = detail.log_tail.clone();
    if let Some(log) = log {
        let copy = log.clone();
        pane = pane.child(
            div()
                .px_2()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(if detail.log_truncated {
                            "失败日志 · 已截断"
                        } else {
                            "失败日志"
                        }),
                )
                .child(icon_button(
                    "gh-pulse-copy-log",
                    IconName::Copy,
                    "复制日志",
                    t.dim,
                    t,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                    },
                )),
        );
        pane = pane.child(
            div()
                .id("gh-pulse-log")
                .flex_1()
                .min_h_0()
                .px_2()
                .pb_2()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.text)
                .when(!wrap, |block| block.whitespace_nowrap())
                .overflow_y_scrollbar()
                .child(if log.is_empty() {
                    SharedString::from("没有失败日志")
                } else {
                    SharedString::from(log)
                }),
        );
    }
    pane
}

fn job_row(index: usize, job: &JobPulse, t: &Palette) -> AnyElement {
    let (icon, color, _) = action_visual(job.status, job.conclusion, t);
    div()
        .id(SharedString::from(format!("gh-pulse-job-{index}")))
        .h(px(26.))
        .px_2()
        .flex()
        .items_center()
        .gap_1p5()
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(t.text)
                .child(SharedString::from(job.name.clone())),
        )
        .child(meta_chip(job.badge().to_owned(), color))
        .into_any_element()
}

fn branch_label(snapshot: &PulseSnapshot) -> String {
    if snapshot.detached {
        return "游离 HEAD".into();
    }
    match (&snapshot.branch, &snapshot.pull) {
        (_, Some(pull)) => format!("{} → {}", pull.head, pull.base),
        (Some(branch), None) => format!("{branch} · 无关联 PR"),
        (None, None) => "无关联 PR".into(),
    }
}

fn identity_tip(snapshot: &PulseSnapshot) -> String {
    match &snapshot.pull {
        Some(pull) => format!("{} → {}\n{}", pull.head, pull.base, pull.title),
        None if snapshot.detached => "游离 HEAD".into(),
        None => snapshot
            .branch
            .clone()
            .unwrap_or_else(|| "无关联 PR".into()),
    }
}

fn review_color(review: &ReviewDecision, t: &Palette) -> Hsla {
    match review {
        ReviewDecision::Approved => t.ok,
        ReviewDecision::ChangesRequested => t.bad,
        ReviewDecision::ReviewRequired => t.warn,
        ReviewDecision::Other(_) => t.dim,
    }
}

fn age_label(at: Instant) -> String {
    let secs = at.elapsed().as_secs();
    if secs < 5 {
        "刚刚".into()
    } else if secs < 60 {
        format!("{secs}s 前")
    } else if secs < 3_600 {
        format!("{}m 前", secs / 60)
    } else {
        format!("{}h 前", secs / 3_600)
    }
}

fn meta_chip(label: String, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px_1p5()
        .rounded_full()
        .bg(soft(color, 0.14))
        .text_xs()
        .text_color(color)
        .child(SharedString::from(label))
}

fn render_auth_notice(status: Option<&GhAuthStatus>, t: &Palette) -> Option<Div> {
    let (icon, message, copy_cmd) = match status? {
        GhAuthStatus::Ready => return None,
        GhAuthStatus::MissingTool => (IconName::TriangleAlert, "未检测到 gh CLI".to_owned(), None),
        GhAuthStatus::Unauthenticated(_) => (
            IconName::KeyRound,
            format!("未登录：{LOGIN_CMD}"),
            Some(LOGIN_CMD),
        ),
        GhAuthStatus::Unavailable(reason) => (IconName::CircleAlert, reason.clone(), None),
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
                        .child(
                            Icon::new(IconName::Copy)
                                .with_size(Size::XSmall)
                                .text_color(t.warn),
                        ),
                )
            }),
    )
}

fn message(text: &str, t: &Palette) -> Div {
    div()
        .px_3()
        .py_2()
        .text_xs()
        .text_color(t.dim)
        .child(SharedString::from(text.to_owned()))
}

fn icon_button(
    id: impl Into<SharedString>,
    icon: IconName,
    tip: &'static str,
    color: Hsla,
    t: &Palette,
    listener: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id.into())
        .size(px(22.))
        .flex_shrink_0()
        .rounded(px(RADIUS_CONTROL))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(listener)
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(color))
        .into_any_element()
}
