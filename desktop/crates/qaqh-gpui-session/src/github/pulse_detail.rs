//! GitHub CI 详情顶部面板：宽屏下将 Jobs（左）与 Steps（右）做成左右分栏，消除中间空白并大幅释放下方实时日志高度；窄屏自动回落上下堆叠。

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Div, FontWeight, Hsla, SharedString, div, px, relative};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;

use crate::store::SessionStore;

use super::card::{action_visual, spin_icon, status_icon};
use super::parser::format_duration;
use super::pulse::{JobPulse, RunDetail, StepPulse};
use super::pulse_map::{is_bad, step_duration_secs};
use super::types::{ActionConclusion, ActionRunStatus};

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
    let has_failure = steps.iter().any(|s| is_bad(s.conclusion));
    let active_step = steps
        .iter()
        .find(|s| s.status == ActionRunStatus::InProgress);
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let total_dur_secs: u64 = steps
        .iter()
        .filter_map(|s| step_duration_secs(s, now_secs))
        .sum();
    let has_any_dur = steps.iter().any(|s| step_duration_secs(s, now_secs).is_some());

    let summary = match active_step {
        Some(step) => format!("Steps {completed}/{total} · #{} {}", step.number, step.name),
        None => format!("Steps {completed}/{total}"),
    };
    let chevron = if collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let progress_ratio = if total == 0 {
        0.0
    } else {
        (completed as f32 / total as f32).clamp(0.0, 1.0)
    };
    let progress_color = if has_failure {
        t.bad
    } else if active_step.is_some() {
        t.warn
    } else if completed == total && total > 0 {
        t.ok
    } else {
        t.accent
    };

    let progress_bar = div()
        .w_full()
        .h(px(2.))
        .flex_shrink_0()
        .bg(t.border_subtle)
        .child(
            div()
                .h_full()
                .w(relative(progress_ratio))
                .bg(progress_color),
        );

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
                )
                .when(has_failure, |row| row.child(meta_chip("失败".into(), t.bad)))
                .when(has_any_dur, |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.faint)
                            .child(SharedString::from(format_duration(total_dur_secs))),
                    )
                }),
        )
        .child(progress_bar);

    if !collapsed {
        let mut list = div()
            .id("gh-steps-list")
            .when(in_split, |el| el.flex_1().min_h_0())
            .when(!in_split, |el| el.max_h(px(136.)))
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .overflow_y_scrollbar();
        for (idx, step) in steps.iter().enumerate() {
            let is_first = idx == 0;
            let is_last = idx + 1 == total;
            let prev_color = (idx > 0).then(|| step_rail_color(&steps[idx - 1], t));
            let curr_color = step_rail_color(step, t);
            list = list.child(step_list_row(
                step,
                is_first,
                is_last,
                prev_color,
                curr_color,
                now_secs,
                t,
            ));
        }
        box_div = box_div.child(list);
    }

    box_div
}

fn step_rail_color(step: &StepPulse, t: &Palette) -> Hsla {
    match (step.status, step.conclusion) {
        (ActionRunStatus::InProgress, _) => soft(t.warn, 0.55),
        (ActionRunStatus::Completed, Some(ActionConclusion::Success)) => soft(t.ok, 0.55),
        (ActionRunStatus::Completed, Some(c)) if is_bad(Some(c)) => soft(t.bad, 0.55),
        _ => t.border_subtle,
    }
}

/// 紧凑版 `AgentStepList` 行：左侧 1px 纵向脊柱串联状态节点，右侧展示真实步骤耗时。
fn step_list_row(
    step: &StepPulse,
    is_first: bool,
    is_last: bool,
    prev_rail: Option<Hsla>,
    curr_rail: Hsla,
    now_secs: i64,
    t: &Palette,
) -> AnyElement {
    let is_active = step.status == ActionRunStatus::InProgress;
    let is_failed = is_bad(step.conclusion);
    let is_skipped = step.conclusion == Some(ActionConclusion::Skipped);
    let duration = step_duration_secs(step, now_secs).map(format_duration);

    let rail = div()
        .w(px(16.))
        .self_stretch()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .w(px(1.))
                .h(px(4.))
                .flex_shrink_0()
                .when(!is_first, |el| el.bg(prev_rail.unwrap_or(t.border_subtle))),
        )
        .child(status_icon(
            SharedString::from(format!("gh-step-spin-{}", step.number)),
            step.status,
            step.conclusion,
            true,
            t,
        ))
        .child(
            div()
                .w(px(1.))
                .flex_1()
                .min_h(px(4.))
                .when(!is_last, |el| el.bg(curr_rail)),
        );

    let name_color = if is_failed {
        t.bad
    } else if is_active {
        t.text
    } else if is_skipped {
        t.faint
    } else {
        t.dim
    };
    let dur_color = if is_failed {
        t.bad
    } else if is_active {
        t.warn
    } else {
        t.faint
    };

    div()
        .min_h(px(22.))
        .px_1()
        .rounded(px(RADIUS_CHIP))
        .when(is_active, |row| row.bg(soft(t.warn, 0.10)))
        .when(is_failed, |row| row.bg(soft(t.bad, 0.10)))
        .flex()
        .items_center()
        .gap_1p5()
        .child(rail)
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
                .font_weight(if is_active || is_failed {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(name_color)
                .child(SharedString::from(step.name.clone())),
        )
        .when_some(duration, |row, text| {
            row.child(
                div()
                    .flex_shrink_0()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .text_color(dur_color)
                    .child(SharedString::from(text)),
            )
        })
        .into_any_element()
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
