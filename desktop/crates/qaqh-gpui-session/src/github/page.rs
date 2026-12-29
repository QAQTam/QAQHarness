//! 当前工作树的 GitHub 单页：内置 OAuth App Device Flow 登录、窄栏 Runs 列表、可点选 Job、自动展开 Steps 与运行中 CI 实时 `backscroll` 流。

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

use super::ansi_log::parse_ansi_log;
use super::card::{action_visual, spin_icon, status_icon};
use super::live_tail::LiveTailState;
use super::parser::format_duration;
use super::pulse::{
    CheckPulse, JobLogState, JobPulse, PulseSnapshot, ReviewDecision, RunDetail, StepPulse,
};
use super::pulse_map::{map_conclusion, map_status};
use super::runner::GhAuthStatus;
use super::tracker::DeviceLoginState;
use super::types::{ActionConclusion, ActionRunStatus};

const RUNS_SIDEBAR_WIDTH: f32 = 196.0;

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

    if let Some(notice) = render_auth_notice(
        store.github.auth_status.as_ref(),
        store.github.device_login.as_ref(),
        store.github.device_login_starting,
        store.github.device_login_error.as_deref(),
        t,
        cx,
    ) {
        column = column.child(div().px_2().pt_2().child(notice));
    }

    if !store
        .github
        .auth_status
        .as_ref()
        .is_some_and(GhAuthStatus::is_ready)
    {
        if store.github.auth_status.is_none() {
            column = column.child(message("正在读取 ~/.qaqh GitHub 凭据…", t));
        }
        return column;
    }

    if let Some(fault) = store.github.pulse.fault.clone()
        && store.github.pulse.snapshot.is_none()
    {
        let refreshing = store.github.pulse.fetching;
        return column.child(
            div()
                .m_2()
                .p_2()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.bad, 0.08))
                .border_1()
                .border_color(soft(t.bad, 0.25))
                .flex()
                .items_start()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(t.bad)
                        .child(SharedString::from(fault.message())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(if refreshing {
                            spin_icon(SharedString::from("gh-fault-retry-spin"), t.accent, true)
                        } else {
                            icon_button(
                                "gh-fault-retry",
                                IconName::RefreshCw,
                                "重试加载 GitHub",
                                t.text,
                                t,
                                cx.listener(|store, _, _, cx| {
                                    store.refresh_github_pulse(cx);
                                }),
                            )
                        })
                        .child(icon_button(
                            "gh-fault-logout",
                            IconName::KeyRound,
                            "退出 GitHub 登录",
                            t.faint,
                            t,
                            cx.listener(|store, _, _, cx| {
                                store.logout_github(cx);
                            }),
                        )),
                ),
        );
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
    let selected_job = store.github.pulse.selected_job;
    let steps_collapsed = store.github.pulse.steps_collapsed;
    let detail = store.github.pulse.detail.clone();
    let detail_loading = store.github.pulse.detail_loading;
    let detail_fault = store.github.pulse.detail_fault.clone();
    let job_log = store.github.pulse.job_log.clone();
    let action_busy = store.github.action_busy;
    let action_notice = store.github.action_notice.clone();
    let auth_meta = match store.github.auth_status.as_ref() {
        Some(GhAuthStatus::Ready {
            login,
            has_web_session,
        }) => (login.clone(), *has_web_session),
        _ => (None, false),
    };

    let web_login_busy = store.github.web_login_cancel.is_some();

    column = column.child(identity_bar(
        &snapshot,
        age.as_deref(),
        refreshing,
        auth_meta.0.as_deref(),
        auth_meta.1,
        web_login_busy,
        t,
        cx,
    ));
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
    if let Some(notice) = action_notice {
        column = column.child(
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(notice)),
        );
    }

    let split = card_width >= 440.0;
    let list = check_list(&snapshot, selected, split, t, cx);
    let detail_pane = detail_pane(
        &snapshot,
        selected,
        selected_job,
        steps_collapsed,
        detail.as_ref(),
        detail_loading,
        detail_fault.as_deref(),
        job_log.as_ref(),
        &store.github.live_tail,
        auth_meta.1,
        action_busy,
        wrap,
        split,
        t,
        cx,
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

#[allow(clippy::too_many_arguments)]
fn identity_bar(
    snapshot: &PulseSnapshot,
    age: Option<&str>,
    refreshing: bool,
    login: Option<&str>,
    has_web_session: bool,
    web_login_busy: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let repo_url = snapshot.repo.url.clone();
    let tip = identity_tip(snapshot, login, has_web_session);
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
                .text_color(if has_web_session { t.ok } else { t.text }),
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
        .when(!has_web_session, |row| {
            row.child(if web_login_busy {
                spin_icon(SharedString::from("gh-cdp-login-spin"), t.accent, true)
            } else {
                icon_button(
                    "gh-cdp-web-login",
                    IconName::Globe,
                    "通过本机 Edge/Chrome (CDP) 获取网页登录态以解锁实时 CI 流",
                    t.warn,
                    t,
                    cx.listener(|store, _, _, cx| {
                        store.start_github_web_cdp_login(cx);
                    }),
                )
            })
        })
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
        .child(icon_button(
            "gh-pulse-logout",
            IconName::KeyRound,
            "退出 GitHub 登录（清理 ~/.qaqh 凭据）",
            t.faint,
            t,
            cx.listener(|store, _, _, cx| {
                store.logout_github(cx);
            }),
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
        .when(split, |el| el.w(px(RUNS_SIDEBAR_WIDTH)).flex_shrink_0())
        .when(!split, |el| el.max_h(px(140.)).flex_shrink_0())
        .min_h_0()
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
    let (_, color, _) = action_visual(check.status, check.conclusion, t);
    let run_id = check.id;
    let url = check.url.clone();
    let duration = check.duration_secs.map(format_duration);
    div()
        .id(SharedString::from(format!("gh-pulse-check-{run_id}")))
        .h(px(26.))
        .px_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1()
        .cursor_pointer()
        .when(active, |row| row.bg(t.accent_soft))
        .when(!active, |row| row.hover(|style| style.bg(t.hover)))
        .on_click(cx.listener(move |store, _, _, cx| {
            store.select_github_check(run_id, cx);
        }))
        .child(status_icon(
            SharedString::from(format!("gh-check-spin-{run_id}")),
            check.status,
            check.conclusion,
            true,
            t,
        ))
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

#[allow(clippy::too_many_arguments)]
fn detail_pane(
    snapshot: &PulseSnapshot,
    selected: Option<u64>,
    selected_job: Option<u64>,
    steps_collapsed: bool,
    detail: Option<&RunDetail>,
    loading: bool,
    fault: Option<&str>,
    job_log: Option<&JobLogState>,
    live_tail: &LiveTailState,
    has_web_session: bool,
    action_busy: bool,
    wrap: bool,
    split: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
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
    let is_running = matches!(
        check.status,
        ActionRunStatus::Queued | ActionRunStatus::InProgress
    );
    let can_rerun = matches!(
        check.conclusion,
        Some(
            ActionConclusion::Failure
                | ActionConclusion::TimedOut
                | ActionConclusion::Cancelled
                | ActionConclusion::ActionRequired
        )
    );
    let live_active_for_run = live_tail.run_id == Some(id) && live_tail.active;

    pane = pane.child(run_header(
        check,
        live_active_for_run,
        live_tail.alive_connected,
        live_tail.last_alive_note.as_deref(),
        has_web_session,
        is_running,
        can_rerun,
        action_busy,
        url,
        t,
        cx,
    ));

    if loading && detail.is_none() {
        pane = pane.child(loading_row("gh-detail-load", "正在读取 job…", t));
    } else if let Some(fault) = fault
        && detail.is_none()
    {
        return pane.child(message(fault, t));
    }

    let current_job = detail.and_then(|d| {
        selected_job
            .and_then(|jid| d.jobs.iter().find(|j| j.id == jid))
            .or_else(|| d.jobs.first())
    });

    if let Some(detail) = detail {
        if let Some(step) = &detail.failed_step {
            pane = pane.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(t.bad)
                    .child(SharedString::from(step.clone())),
            );
        }
        let mut jobs = div()
            .id("gh-pulse-jobs")
            .max_h(px(156.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .px_1()
            .py_1()
            .border_b_1()
            .border_color(t.border_subtle)
            .overflow_y_scrollbar();
        if detail.jobs.is_empty() {
            jobs = jobs.child(message("没有 job", t));
        }
        for job in &detail.jobs {
            let is_sel = current_job.is_some_and(|sel| sel.id == job.id);
            jobs = jobs.child(job_row(job, is_sel, t, cx));
        }
        pane = pane.child(jobs);
    }

    let live_matches_job = live_tail.run_id == Some(id)
        && (live_tail.job_id == current_job.map(|j| j.id) || live_tail.job_id.is_none());
    let steps = resolve_steps(live_tail, live_matches_job, current_job);
    if !steps.is_empty() {
        pane = pane.child(steps_panel(&steps, steps_collapsed, t, cx));
    }

    let job_is_active = current_job.map_or(is_running, JobPulse::is_active);
    if job_is_active {
        if !has_web_session {
            pane = pane.child(message(
                "当前仅 OAuth REST 模式；运行 `qaqh github import-web <storage-state.json>` 后可实时查看运行中 CI 日志流。",
                t,
            ));
            return pane;
        }
        if let Some(degraded) = &live_tail.degraded
            && live_matches_job
        {
            pane = pane.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(t.warn)
                    .child(SharedString::from(format!("实时降级：{degraded}"))),
            );
        }
        let label = if live_matches_job {
            match &live_tail.step_label {
                Some(step) => format!("实时日志 · {step} ({} 行)", live_tail.lines.len()),
                None => "实时日志 · 正在连接实时流…".into(),
            }
        } else {
            "实时日志 · 切换任务中…".into()
        };
        let body = if live_matches_job {
            live_tail.joined_text()
        } else {
            String::new()
        };
        return append_log_block(
            pane,
            "gh-pulse-live-log",
            &label,
            body,
            live_matches_job && live_tail.active,
            wrap,
            t,
        );
    }

    if let Some(job) = current_job {
        if let Some(log) = job_log.filter(|l| l.job_id == job.id) {
            if log.loading {
                return pane.child(loading_row("gh-job-log-load", "正在拉取 Job 日志…", t));
            }
            if let Some(err) = &log.fault {
                return pane.child(message(&format!("拉取日志失败：{err}"), t));
            }
            if let Some(text) = &log.text {
                let title = if log.truncated {
                    format!("Job 日志 · {} · 已截断", job.name)
                } else {
                    format!("Job 日志 · {}", job.name)
                };
                return append_log_block(pane, "gh-pulse-log", &title, text.clone(), false, wrap, t);
            }
        }
        pane = pane.child(message("点击左侧或上方 Job 可查看日志", t));
    }

    pane
}

#[allow(clippy::too_many_arguments)]
fn run_header(
    check: &CheckPulse,
    live_active: bool,
    alive_connected: bool,
    last_alive_note: Option<&str>,
    has_web_session: bool,
    is_running: bool,
    can_rerun: bool,
    action_busy: bool,
    url: String,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let live_badge = if live_active {
        let tip = match (alive_connected, last_alive_note) {
            (true, Some(note)) => format!("alive.github.com 实时推送中\n最近事件：{note}"),
            (true, None) => "alive.github.com 实时推送已连接".into(),
            (false, _) => "Web backscroll 实时轮询中".into(),
        };
        Some(
            div()
                .id("gh-live-badge")
                .flex_shrink_0()
                .px_1p5()
                .py_0p5()
                .rounded_full()
                .bg(soft(t.ok, 0.14))
                .flex()
                .items_center()
                .gap_1()
                .tooltip(move |window, cx| {
                    Tooltip::new(SharedString::from(tip.clone())).build(window, cx)
                })
                .child(spin_icon(SharedString::from("gh-live-spin"), t.ok, true))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.ok)
                        .child("LIVE"),
                )
                .into_any_element(),
        )
    } else if is_running && !has_web_session {
        Some(
            div()
                .id("gh-rest-badge")
                .flex_shrink_0()
                .px_1p5()
                .rounded_full()
                .bg(soft(t.dim, 0.14))
                .text_xs()
                .text_color(t.dim)
                .tooltip(|window, cx| {
                    Tooltip::new("仅 REST 状态模式；导入 Web 会话可启用实时流").build(window, cx)
                })
                .child("REST")
                .into_any_element(),
        )
    } else {
        None
    };

    div()
        .h(px(28.))
        .px_2()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .border_b_1()
        .border_color(t.border_subtle)
        .child(status_icon(
            SharedString::from(format!("gh-run-hdr-spin-{}", check.id)),
            check.status,
            check.conclusion,
            true,
            t,
        ))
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
        .children(live_badge)
        .when(can_rerun, |row| {
            row.child(icon_button(
                "gh-pulse-rerun-failed",
                IconName::RotateCcw,
                "重跑失败的任务",
                if action_busy { t.accent } else { t.dim },
                t,
                cx.listener(|store, _, _, cx| {
                    store.rerun_selected_github_run(cx);
                }),
            ))
        })
        .when(is_running, |row| {
            row.child(icon_button(
                "gh-pulse-cancel-run",
                IconName::CircleStop,
                "取消正在运行的 workflow",
                if action_busy { t.warn } else { t.bad },
                t,
                cx.listener(|store, _, _, cx| {
                    store.cancel_selected_github_run(cx);
                }),
            ))
        })
        .child(icon_button(
            "gh-pulse-open-run",
            IconName::ExternalLink,
            "在浏览器中打开",
            t.dim,
            t,
            move |_, _, cx| cx.open_url(&url),
        ))
}

fn resolve_steps(
    live_tail: &LiveTailState,
    live_matches_job: bool,
    current_job: Option<&JobPulse>,
) -> Vec<StepPulse> {
    if live_matches_job && !live_tail.steps.is_empty() {
        return live_tail
            .steps
            .iter()
            .map(|s| StepPulse {
                number: s.number,
                name: s.name.clone(),
                status: map_status(s.status),
                conclusion: s.conclusion.map(map_conclusion),
            })
            .collect();
    }
    current_job
        .map(|job| job.steps.clone())
        .unwrap_or_default()
}

fn steps_panel(
    steps: &[StepPulse],
    collapsed: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let total = steps.len();
    let completed = steps
        .iter()
        .filter(|s| s.status == ActionRunStatus::Completed)
        .count();
    let active_step = steps
        .iter()
        .find(|s| s.status == ActionRunStatus::InProgress);
    let summary = match active_step {
        Some(step) => format!("Steps {completed}/{total} · #{} {}", step.number, step.name),
        None => format!("Steps {completed}/{total}"),
    };
    let chevron = if collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };

    let mut box_div = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(t.border_subtle)
        .child(
            div()
                .id("gh-steps-toggle")
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .hover(|style| style.bg(t.hover))
                .on_click(cx.listener(|store, _, _, cx| {
                    store.toggle_github_steps(cx);
                }))
                .child(Icon::new(chevron).with_size(Size::XSmall).text_color(t.dim))
                .when_some(active_step, |row, step| {
                    row.child(spin_icon(
                        SharedString::from(format!("gh-steps-hdr-spin-{}", step.number)),
                        t.warn,
                        true,
                    ))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(summary)),
                ),
        );

    if !collapsed {
        let mut list = div()
            .id("gh-steps-list")
            .max_h(px(136.))
            .px_2()
            .pb_1()
            .flex()
            .flex_col()
            .gap_0p5()
            .overflow_y_scrollbar();
        for step in steps {
            let is_active = step.status == ActionRunStatus::InProgress;
            list = list.child(
                div()
                    .h(px(20.))
                    .px_1()
                    .rounded(px(RADIUS_CHIP))
                    .when(is_active, |row| row.bg(soft(t.warn, 0.10)))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(status_icon(
                        SharedString::from(format!("gh-step-spin-{}", step.number)),
                        step.status,
                        step.conclusion,
                        true,
                        t,
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(format!("#{}", step.number))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(if is_active { t.text } else { t.dim })
                            .child(SharedString::from(step.name.clone())),
                    ),
            );
        }
        box_div = box_div.child(list);
    }

    box_div
}

fn append_log_block(
    pane: Div,
    id: &'static str,
    title: &str,
    log: String,
    spinning: bool,
    wrap: bool,
    t: &Palette,
) -> Div {
    let parsed = parse_ansi_log(&log, t);
    let copy = parsed.plain.clone();
    let styled = parsed.into_styled_text();
    pane.child(
        div()
            .h(px(24.))
            .px_2()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(spinning, |row| {
                        row.child(spin_icon(SharedString::from(format!("{id}-spin")), t.ok, true))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(title.to_owned())),
                    ),
            )
            .child(icon_button(
                SharedString::from(format!("{id}-copy")),
                IconName::Copy,
                "复制日志",
                t.dim,
                t,
                move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                },
            )),
    )
    .child(
        div()
            .id(id)
            .flex_1()
            .min_h_0()
            .px_2()
            .pb_2()
            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
            .text_xs()
            .text_color(t.text)
            .when(!wrap, |block| block.whitespace_nowrap())
            .overflow_y_scrollbar()
            .child(styled),
    )
}

fn job_row(
    job: &JobPulse,
    selected: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> AnyElement {
    let (_, color, _) = action_visual(job.status, job.conclusion, t);
    let job_id = job.id;
    let active_step = job
        .steps
        .iter()
        .find(|s| s.status == ActionRunStatus::InProgress)
        .map(|s| s.name.clone());

    div()
        .id(SharedString::from(format!("gh-pulse-job-{job_id}")))
        .h(px(26.))
        .px_2()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .when(selected, |row| row.bg(t.accent_soft))
        .when(!selected, |row| row.hover(|style| style.bg(t.hover)))
        .on_click(cx.listener(move |store, _, _, cx| {
            store.select_github_job(job_id, cx);
        }))
        .child(status_icon(
            SharedString::from(format!("gh-job-spin-{job_id}")),
            job.status,
            job.conclusion,
            true,
            t,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(t.text)
                .child(SharedString::from(job.name.clone())),
        )
        .when_some(active_step, |row, step| {
            row.child(
                div()
                    .max_w(px(160.))
                    .truncate()
                    .text_xs()
                    .text_color(t.dim)
                    .child(SharedString::from(step)),
            )
        })
        .child(meta_chip(job.badge().to_owned(), color))
        .into_any_element()
}

fn loading_row(id: &'static str, text: &'static str, t: &Palette) -> Div {
    div()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_1p5()
        .child(spin_icon(SharedString::from(id), t.dim, true))
        .child(div().text_xs().text_color(t.dim).child(text))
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

fn identity_tip(snapshot: &PulseSnapshot, login: Option<&str>, has_web_session: bool) -> String {
    let head = match &snapshot.pull {
        Some(pull) => format!("{} → {}\n{}", pull.head, pull.base, pull.title),
        None if snapshot.detached => "游离 HEAD".into(),
        None => snapshot
            .branch
            .clone()
            .unwrap_or_else(|| "无关联 PR".into()),
    };
    let mode = if has_web_session {
        "OAuth + 实时 Web"
    } else {
        "OAuth REST"
    };
    match login {
        Some(user) => format!("{head}\n@{user} · {mode}"),
        None => format!("{head}\n{mode}"),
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

fn render_auth_notice(
    status: Option<&GhAuthStatus>,
    device: Option<&DeviceLoginState>,
    starting: bool,
    login_error: Option<&str>,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Option<Div> {
    if let Some(dev) = device {
        let code = dev.user_code.clone();
        let uri = dev.verification_uri.clone();
        return Some(
            div()
                .px_2()
                .py_1()
                .rounded(px(RADIUS_CONTROL))
                .bg(soft(t.accent, 0.10))
                .border_1()
                .border_color(soft(t.accent, 0.28))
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
                        .child(spin_icon(SharedString::from("gh-dev-spin"), t.accent, true))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                                .text_xs()
                                .text_color(t.text)
                                .child(SharedString::from(format!("验证码：{}", dev.user_code))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(icon_button(
                            "gh-copy-device-code",
                            IconName::Copy,
                            "复制验证码",
                            t.accent,
                            t,
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                            },
                        ))
                        .child(icon_button(
                            "gh-open-device-uri",
                            IconName::ExternalLink,
                            "打开 GitHub 授权页",
                            t.accent,
                            t,
                            move |_, _, cx| cx.open_url(&uri),
                        ))
                        .child(icon_button(
                            "gh-cancel-device-login",
                            IconName::X,
                            "取消登录",
                            t.dim,
                            t,
                            cx.listener(|store, _, _, cx| {
                                store.cancel_github_device_login(cx);
                            }),
                        )),
                ),
        );
    }

    let (icon, message, show_login) = match status? {
        GhAuthStatus::Ready { .. } => return None,
        GhAuthStatus::Unauthenticated(_) => (
            IconName::KeyRound,
            if starting {
                "正在申请 GitHub 设备码…".to_owned()
            } else if let Some(err) = login_error {
                format!("登录失败：{err}")
            } else {
                "未登录 GitHub（OAuth 凭据存 ~/.qaqh）".to_owned()
            },
            true,
        ),
        GhAuthStatus::Unavailable(reason) => (IconName::CircleAlert, reason.clone(), true),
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
                            .text_xs()
                            .text_color(t.warn)
                            .child(SharedString::from(message)),
                    ),
            )
            .when(show_login, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(icon_button(
                            "gh-recheck-auth",
                            IconName::RefreshCw,
                            "重新读取 ~/.qaqh 凭据",
                            t.dim,
                            t,
                            cx.listener(|store, _, _, cx| {
                                store.check_github_auth(true, cx);
                            }),
                        ))
                        .child(icon_button(
                            "gh-start-device-login",
                            IconName::KeyRound,
                            "通过 GitHub OAuth 登录",
                            t.warn,
                            t,
                            cx.listener(|store, _, _, cx| {
                                store.start_github_device_login(cx);
                            }),
                        )),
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
