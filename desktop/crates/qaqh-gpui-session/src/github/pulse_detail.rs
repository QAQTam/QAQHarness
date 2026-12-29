//! GitHub CI 详情顶部面板：宽屏下将 Jobs（左）与 Steps（右）做成左右分栏，消除中间空白并大幅释放下方实时日志高度；窄屏自动回落上下堆叠。

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::card::{action_visual, spin_icon, status_icon};
use super::pulse::{JobPulse, RunDetail, StepPulse};
use super::types::ActionRunStatus;

const TOP_SPLIT_HEIGHT: f32 = 168.0;

/// 渲染 `Jobs` + `Steps` 顶部区域：
/// - `side_by_side && !steps.is_empty() && !steps_collapsed`：左右两栏并排（各占 50%，共享 168px 高度，各自独立滚动）
/// - 其他情况（窄屏、无 Steps 或 Steps 已折叠）：垂直堆叠。
pub(super) fn jobs_and_steps_band(
    detail: Option<&RunDetail>,
    current_job: Option<&JobPulse>,
    steps: &[StepPulse],
    steps_collapsed: bool,
    side_by_side: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Option<AnyElement> {
    let has_detail = detail.is_some();
    let has_steps = !steps.is_empty();
    if !has_detail && !has_steps {
        return None;
    }

    if side_by_side && has_detail && has_steps && !steps_collapsed {
        let detail = detail.expect("checked has_detail");
        let left = jobs_column(detail, current_job, true, t, cx);
        let right = steps_panel(steps, false, true, t, cx);
        return Some(
            div()
                .h(px(TOP_SPLIT_HEIGHT))
                .flex_shrink_0()
                .flex()
                .flex_row()
                .min_w_0()
                .border_b_1()
                .border_color(t.border_subtle)
                .child(left)
                .child(right)
                .into_any_element(),
        );
    }

    let mut stack = div().flex_shrink_0().flex().flex_col().min_w_0();
    if let Some(detail) = detail {
        stack = stack.child(jobs_column(detail, current_job, false, t, cx));
    }
    if has_steps {
        stack = stack.child(steps_panel(steps, steps_collapsed, false, t, cx));
    }
    Some(stack.into_any_element())
}

fn jobs_column(
    detail: &RunDetail,
    current_job: Option<&JobPulse>,
    in_split: bool,
    t: &Palette,
    cx: &mut Context<SessionStore>,
) -> Div {
    let total = detail.jobs.len();
    let running = detail.jobs.iter().filter(|j| j.is_active()).count();
    let header_text = if running > 0 {
        format!("Jobs {running}/{total} 运行中")
    } else {
        format!("Jobs ({total})")
    };

    let mut list = div()
        .id("gh-pulse-jobs")
        .when(in_split, |el| el.flex_1().min_h_0())
        .when(!in_split, |el| el.max_h(px(148.)))
        .flex()
        .flex_col()
        .gap_0p5()
        .px_1()
        .pb_1()
        .overflow_y_scrollbar();

    if detail.jobs.is_empty() {
        list = list.child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(t.dim)
                .child("没有 job"),
        );
    }
    for job in &detail.jobs {
        let is_sel = current_job.is_some_and(|sel| sel.id == job.id);
        list = list.child(job_row(job, is_sel, in_split, t, cx));
    }

    div()
        .when(in_split, |el| {
            el.flex_1()
                .min_w_0()
                .h_full()
                .border_r_1()
                .border_color(t.border_subtle)
        })
        .when(!in_split, |el| {
            el.flex_shrink_0()
                .border_b_1()
                .border_color(t.border_subtle)
        })
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(24.))
                .px_2()
                .flex_shrink_0()
                .flex()
                .items_center()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(header_text)),
        )
        .child(list)
}

fn steps_panel(
    steps: &[StepPulse],
    collapsed: bool,
    in_split: bool,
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
        .when(in_split, |el| el.flex_1().min_w_0().h_full())
        .when(!in_split, |el| {
            el.flex_shrink_0()
                .border_b_1()
                .border_color(t.border_subtle)
        })
        .flex()
        .flex_col()
        .child(
            div()
                .id("gh-steps-toggle")
                .h(px(24.))
                .px_2()
                .flex_shrink_0()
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
            .when(in_split, |el| el.flex_1().min_h_0())
            .when(!in_split, |el| el.max_h(px(136.)))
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

fn job_row(
    job: &JobPulse,
    selected: bool,
    compact: bool,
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
    let tooltip_text = match &active_step {
        Some(step) => format!("{} · {}", job.name, step),
        None => job.name.clone(),
    };

    div()
        .id(SharedString::from(format!("gh-pulse-job-{job_id}")))
        .h(px(24.))
        .px_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .when(selected, |row| row.bg(t.accent_soft))
        .when(!selected, |row| row.hover(|style| style.bg(t.hover)))
        .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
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
        .when(!compact, |row| {
            row.when_some(active_step, |row, step| {
                row.child(
                    div()
                        .max_w(px(140.))
                        .truncate()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(step)),
                )
            })
        })
        .child(meta_chip(job.badge().to_owned(), color))
        .into_any_element()
}

fn meta_chip(label: String, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded_full()
        .bg(soft(color, 0.14))
        .text_xs()
        .text_color(color)
        .child(SharedString::from(label))
}
