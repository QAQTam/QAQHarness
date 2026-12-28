//! 消息区内联 Todo 进度条与完成态环状徽标（取代原右侧浮层/推挤 `todo_card_panel`）。
//!
//! ## 交互语义（与 `WorkTrace` 折叠完全解耦）
//! - `todos` 为会话级单一快照（`store.todos`），**只锚定在最新一轮用户消息与首个工具/`WorkTrace` 之间**；
//! - 存在未完成项（`done < total`）时：渲染紧凑内联卡片，默认展开（可点击收起为单行），即使折叠工具输出也能清晰感知；
//! - **全部完成（`done == total`）时**：内联卡片彻底消失，只在对应 `WorkTrace` 摘要行留下「环状进度条 + `N/M`」徽标
//!   （若该轮无 `WorkTrace` 摘要行，则在原锚点位置留一枚极薄的环状 `N/M` 徽标），点击徽标可按需弹出已完成清单。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, Div, Entity, FontWeight, Hsla, LineCap, LineJoin, PathBuilder, PathStyle,
    SharedString, StrokeOptions, Window, canvas, div, point, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CARD, RADIUS_CHIP, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::motion::{effective_motion, spring_chevron};
use qaqh_gpui_kit::settings::MotionLevel;
use qaqh_gpui_kit::theme::Palette;

use crate::store::{SessionStore, TodoRow};

/// 内联 Todo 折叠态本地状态。
#[derive(Clone, Debug, Default)]
pub struct InlineTodoState {
    /// 未完成卡片是否手动折叠成单行。
    pub collapsed: bool,
}

/// `(done, total)`；空列表返回 `None`。
pub fn progress(todos: &[TodoRow]) -> Option<(usize, usize)> {
    if todos.is_empty() {
        return None;
    }
    let done = todos
        .iter()
        .filter(|item| item.status == "completed")
        .count();
    Some((done, todos.len()))
}

/// 是否全部完成（非空且 `done == total`）。
pub fn all_completed(todos: &[TodoRow]) -> bool {
    progress(todos).is_some_and(|(done, total)| done == total)
}

/// 是否渲染消息区内联大卡片（有未完成项才显示；全完成即彻底消失）。
pub fn should_show_inline_card(todos: &[TodoRow]) -> bool {
    progress(todos).is_some_and(|(done, total)| done < total)
}

/// 返回当前高亮项（优先 `in_progress`，否则首个未完成项）。
pub fn active_item(todos: &[TodoRow]) -> Option<&TodoRow> {
    todos
        .iter()
        .find(|item| item.status == "in_progress")
        .or_else(|| todos.iter().find(|item| item.status != "completed"))
}

/// 矢量环状进度条（`canvas` 分段描边，高 DPI 清晰）。
pub fn progress_ring(
    done: usize,
    total: usize,
    diameter: f32,
    stroke_width: f32,
    t: &Palette,
) -> Div {
    let ratio = if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    };
    let track_color = soft(t.faint, 0.35);
    let fill_color = if total > 0 && done >= total {
        t.ok
    } else {
        t.accent
    };
    div().size(px(diameter)).flex_shrink_0().child(
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let center = bounds.center();
                let radius = (diameter * 0.5 - stroke_width * 0.5).max(1.0);
                paint_arc(window, center, radius, stroke_width, 1.0, track_color);
                if ratio > 0.001 {
                    paint_arc(window, center, radius, stroke_width, ratio, fill_color);
                }
            },
        )
        .size_full(),
    )
}

fn paint_arc(
    window: &mut Window,
    center: gpui_kit::Point<gpui_kit::Pixels>,
    radius: f32,
    stroke_width: f32,
    fraction: f32,
    color: Hsla,
) {
    let segments = ((fraction * 32.0).ceil() as usize).max(2);
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = fraction.clamp(0.0, 1.0) * std::f32::consts::TAU;
    let mut builder = PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
        line_width: stroke_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    for step in 0..=segments {
        let angle = start + sweep * (step as f32 / segments as f32);
        let p = point(
            center.x + px(angle.cos() * radius),
            center.y + px(angle.sin() * radius),
        );
        if step == 0 {
            builder.move_to(p);
        } else {
            builder.line_to(p);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn todo_status_icon(status: &str, t: &Palette) -> AnyElement {
    match status {
        "completed" => Icon::new(IconName::CircleCheck)
            .with_size(Size::XSmall)
            .text_color(t.faint)
            .into_any_element(),
        "cancelled" => Icon::new(IconName::CircleX)
            .with_size(Size::XSmall)
            .text_color(t.faint)
            .into_any_element(),
        "in_progress" => Icon::new(IconName::LoaderCircle)
            .with_size(Size::XSmall)
            .text_color(t.text)
            .into_any_element(),
        _ => Icon::new(IconName::Circle)
            .with_size(Size::XSmall)
            .text_color(t.faint)
            .into_any_element(),
    }
}

fn todo_row_el(id: SharedString, item: &TodoRow, t: &Palette) -> gpui_kit::Stateful<Div> {
    let done = item.status == "completed" || item.status == "cancelled";
    let in_progress = item.status == "in_progress";
    let label = if !item.title.trim().is_empty() {
        item.title.trim()
    } else {
        item.description.trim()
    };
    let mut tip = if !item.description.trim().is_empty() && item.description.trim() != label {
        format!("{label}\n{}", item.description.trim())
    } else {
        label.to_owned()
    };
    if let Some(ev) = item
        .evidence
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tip.push_str(&format!("\n原因：{ev}"));
    }
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .px_1()
        .py(px(3.))
        .rounded(px(RADIUS_CHIP))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(todo_status_icon(&item.status, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(if in_progress {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if done { t.dim } else { t.text })
                .child(SharedString::from(label.to_owned())),
        )
}

/// 消息区内联进度卡片（无顶栏极简细线框，仅当 `should_show_inline_card` 为真时调用）：
/// - 对齐 AGY 极简态：不放「任务进度」标题条、不铺底色高亮条、不对完成项画重删除线；
/// - 点击卡片可轻切为单行摘要（ring + `N/M` + 当前进行项），再点还原列表；
/// - 全部完成时本卡彻底消失，只在 `WorkTrace` 摘要行留下环状进度条 + `N/M`。
pub fn render_inline_card(
    entity: &Entity<SessionStore>,
    todos: &[TodoRow],
    collapsed: bool,
    t: &Palette,
    cx: &gpui_kit::App,
) -> gpui_kit::Stateful<Div> {
    let (done, total) = progress(todos).unwrap_or((0, 0));
    let animate_motion = effective_motion(cx) != MotionLevel::Off;
    let active_label = active_item(todos)
        .map(|item| {
            if !item.title.trim().is_empty() {
                item.title.trim()
            } else {
                item.description.trim()
            }
        })
        .unwrap_or("推进中");
    let weak = entity.downgrade();

    if collapsed {
        return div()
            .id("inline-todo-header")
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .rounded(px(RADIUS_CARD))
            .bg(t.card)
            .border_1()
            .border_color(t.border_subtle)
            .hover(|el| el.bg(t.hover))
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |store, cx| {
                    store.inline_todo.collapsed = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .flex_1()
                    .child(progress_ring(done, total, 13.0, 1.8, t))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(format!("{done}/{total}"))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(t.text)
                            .child(SharedString::from(active_label.to_owned())),
                    ),
            )
            .child(spring_chevron(
                "inline-todo-chev",
                false,
                t.faint,
                animate_motion,
            ));
    }

    let mut rows = div().flex().flex_col().gap_0p5();
    for (idx, item) in todos.iter().enumerate() {
        rows = rows.child(todo_row_el(
            SharedString::from(format!("inline-todo-row-{idx}")),
            item,
            t,
        ));
    }
    div()
        .id("inline-todo-header")
        .w_full()
        .px_3()
        .py_2()
        .rounded(px(RADIUS_CARD))
        .bg(t.card)
        .border_1()
        .border_color(t.border_subtle)
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |store, cx| {
                store.inline_todo.collapsed = true;
                cx.notify();
            });
        })
        .child(rows)
}

/// 全部完成时留在 `WorkTrace` 摘要行（或兜底行）的紧凑「环状进度条 + `N/M`」徽标，
/// 点击弹出只读已完成清单，避免展开/折叠误触发 `WorkTrace`。
pub fn completed_badge(
    id: SharedString,
    todos: Vec<TodoRow>,
    t: &Palette,
    cx: &gpui_kit::App,
) -> AnyElement {
    let Some((done, total)) = progress(&todos) else {
        return div().into_any_element();
    };
    let palette = *t;
    let trigger = Button::new(id.clone())
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(gpui_kit::transparent_black())
                .foreground(palette.ok)
                .hover(soft(palette.ok, 0.12))
                .active(soft(palette.ok, 0.18)),
        )
        .tooltip("查看已完成任务清单")
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation()
                })
                .child(progress_ring(done, total, 12.0, 1.8, &palette))
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(palette.ok)
                        .child(SharedString::from(format!("{done}/{total}"))),
                ),
        );

    Popover::new(SharedString::from(format!("{id}-popover")))
        .anchor(Anchor::TopRight)
        .appearance(false)
        .trigger(trigger)
        .content(move |_, _, _| {
            let mut body = div()
                .w(px(280.))
                .max_h(px(260.))
                .p_2()
                .rounded(px(RADIUS_POPOVER))
                .bg(palette.card)
                .border_1()
                .border_color(palette.border_subtle)
                .shadow(shadow_popover(&palette))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(progress_ring(done, total, 12.0, 1.8, &palette))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child(SharedString::from(format!("已完成 {done}/{total}"))),
                        ),
                );
            for (idx, item) in todos.iter().enumerate() {
                body = body.child(todo_row_el(
                    SharedString::from(format!("{id}-item-{idx}")),
                    item,
                    &palette,
                ));
            }
            body
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(title: &str, status: &str) -> TodoRow {
        TodoRow {
            title: title.to_owned(),
            description: String::new(),
            status: status.to_owned(),
            evidence: None,
        }
    }

    #[test]
    fn inline_card_visible_only_while_incomplete_and_hides_when_all_done() {
        assert!(!should_show_inline_card(&[]));
        assert!(!all_completed(&[]));

        let partial = vec![row("step 1", "completed"), row("step 2", "in_progress")];
        assert!(should_show_inline_card(&partial));
        assert!(!all_completed(&partial));
        assert_eq!(progress(&partial), Some((1, 2)));
        assert_eq!(
            active_item(&partial).map(|r| r.title.as_str()),
            Some("step 2")
        );

        let done = vec![row("step 1", "completed"), row("step 2", "completed")];
        assert!(!should_show_inline_card(&done));
        assert!(all_completed(&done));
        assert_eq!(progress(&done), Some((2, 2)));
    }
}
