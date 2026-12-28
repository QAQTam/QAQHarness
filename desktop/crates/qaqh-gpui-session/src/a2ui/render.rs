use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Disableable as _, Sizable as _, Size};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, FontWeight, Hsla, SharedString, div, px, relative};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_CONTROL, card_padded, pill, soft};
use qaqh_gpui_kit::theme::{ActiveTheme as _, Palette};
use qaqh_protocol::a2ui::{
    A2uiAlign, A2uiButtonVariant, A2uiComponent, A2uiComponentKind, A2uiDirection, A2uiTextVariant,
    A2uiTone, MAX_TREE_DEPTH, SurfaceDocument,
};

use super::cache::CachedInput;
use super::{A2uiEvent, A2uiEventHandler, SurfaceEntityCache};

/// Render an entire A2UI `SurfaceDocument` using `gpui-kit 0.11` and `*cx.colors()`.
pub fn render_surface(
    doc: &SurfaceDocument,
    cache: &SurfaceEntityCache,
    on_event: &A2uiEventHandler,
    cx: &App,
) -> AnyElement {
    render_surface_with_mode(doc, cache, on_event, false, cx)
}

/// Render an A2UI `SurfaceDocument`; when `streaming == true`, missing forward-referenced nodes
/// render as subtle skeleton bars instead of error guard notices.
pub fn render_surface_with_mode(
    doc: &SurfaceDocument,
    cache: &SurfaceEntityCache,
    on_event: &A2uiEventHandler,
    streaming: bool,
    cx: &App,
) -> AnyElement {
    let t = *cx.colors();
    render_node(doc, &doc.root_id, 1, cache, on_event, streaming, &t, cx)
}

fn render_node(
    doc: &SurfaceDocument,
    component_id: &str,
    depth: usize,
    cache: &SurfaceEntityCache,
    on_event: &A2uiEventHandler,
    streaming: bool,
    t: &Palette,
    cx: &App,
) -> AnyElement {
    if depth > MAX_TREE_DEPTH {
        return render_guard_notice("嵌套深度超过上限", t);
    }
    let Some(component) = doc.component(component_id) else {
        return if streaming {
            render_streaming_skeleton(t)
        } else {
            render_guard_notice("缺失组件节点", t)
        };
    };

    render_component(doc, component, depth, cache, on_event, streaming, t, cx)
}

fn render_streaming_skeleton(t: &Palette) -> AnyElement {
    div()
        .h(px(14.0))
        .w(relative(0.45))
        .rounded(px(RADIUS_CHIP))
        .bg(soft(t.dim, 0.14))
        .into_any_element()
}

fn render_component(
    doc: &SurfaceDocument,
    component: &A2uiComponent,
    depth: usize,
    cache: &SurfaceEntityCache,
    on_event: &A2uiEventHandler,
    streaming: bool,
    t: &Palette,
    cx: &App,
) -> AnyElement {
    let sid = &doc.surface_id;
    let cid = &component.id;

    match &component.kind {
        A2uiComponentKind::Column {
            children,
            gap,
            align,
        } => {
            let mut col = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(f32::from(gap.unwrap_or(8))));
            col = apply_cross_align(col, *align, A2uiAlign::Stretch);
            for child_id in children {
                col = col.child(render_node(
                    doc,
                    child_id,
                    depth + 1,
                    cache,
                    on_event,
                    streaming,
                    t,
                    cx,
                ));
            }
            col.into_any_element()
        }
        A2uiComponentKind::Row {
            children,
            gap,
            align,
        } => {
            let mut row = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(f32::from(gap.unwrap_or(8))));
            row = apply_cross_align(row, *align, A2uiAlign::Start);
            for child_id in children {
                row = row.child(render_node(
                    doc,
                    child_id,
                    depth + 1,
                    cache,
                    on_event,
                    streaming,
                    t,
                    cx,
                ));
            }
            row.into_any_element()
        }
        A2uiComponentKind::Card {
            title,
            subtitle,
            child,
        } => {
            let mut container = card_padded(t)
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2p5();
            if title.is_some() || subtitle.is_some() {
                let mut header = div().flex().flex_col().gap_0p5();
                if let Some(bound_title) = title {
                    header = header.child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text)
                            .child(SharedString::from(doc.resolve_string(bound_title))),
                    );
                }
                if let Some(bound_sub) = subtitle {
                    header = header.child(
                        div()
                            .text_xs()
                            .text_color(t.dim)
                            .child(SharedString::from(doc.resolve_string(bound_sub))),
                    );
                }
                container = container.child(header);
            }
            container
                .child(render_node(
                    doc,
                    child,
                    depth + 1,
                    cache,
                    on_event,
                    streaming,
                    t,
                    cx,
                ))
                .into_any_element()
        }
        A2uiComponentKind::List {
            children,
            direction,
            gap,
        } => {
            let gap_px = px(f32::from(gap.unwrap_or(6)));
            let is_vertical = matches!(direction, A2uiDirection::Vertical);
            let mut list = match direction {
                A2uiDirection::Vertical => div().w_full().min_w_0().flex().flex_col().gap(gap_px),
                A2uiDirection::Horizontal => div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(gap_px),
            };
            for child_id in children {
                list = list.child(
                    div()
                        .when(is_vertical, |d| d.w_full())
                        .min_w_0()
                        .rounded(px(RADIUS_CHIP))
                        .border_1()
                        .border_color(t.border_subtle)
                        .bg(t.surface_subtle)
                        .p_2()
                        .child(render_node(
                            doc,
                            child_id,
                            depth + 1,
                            cache,
                            on_event,
                            streaming,
                            t,
                            cx,
                        )),
                );
            }
            list.into_any_element()
        }
        A2uiComponentKind::Tabs {
            tabs,
            selected_index,
        } => {
            if tabs.is_empty() {
                return div().into_any_element();
            }
            let active_idx = cache.tab_index(sid, cid).min(tabs.len().saturating_sub(1));
            let handler = on_event.clone();
            let sid_owned = sid.clone();
            let cid_owned = cid.clone();
            let path_owned = selected_index.clone();
            let tab_items: Vec<Tab> = tabs
                .iter()
                .map(|tab| Tab::new().label(doc.resolve_string(&tab.label)))
                .collect();
            let bar = TabBar::new(SharedString::from(format!("a2ui-tabs-{sid}-{cid}")))
                .underline()
                .selected_index(active_idx)
                .children(tab_items)
                .on_click(move |idx, _, cx| {
                    handler(
                        A2uiEvent::TabSelected {
                            surface_id: sid_owned.clone(),
                            component_id: cid_owned.clone(),
                            index: *idx,
                            selected_index_path: path_owned.clone(),
                        },
                        cx,
                    );
                });
            let active_child = render_node(
                doc,
                &tabs[active_idx].child,
                depth + 1,
                cache,
                on_event,
                streaming,
                t,
                cx,
            );
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_3()
                .child(bar)
                .child(active_child)
                .into_any_element()
        }
        A2uiComponentKind::Divider { orientation } => match orientation {
            A2uiDirection::Horizontal => div()
                .w_full()
                .h(px(1.))
                .bg(t.border_subtle)
                .into_any_element(),
            A2uiDirection::Vertical => div()
                .w(px(1.))
                .min_h(px(16.))
                .bg(t.border_subtle)
                .into_any_element(),
        },
        A2uiComponentKind::Text { text, variant } => {
            let content = SharedString::from(doc.resolve_string(text));
            match variant {
                A2uiTextVariant::Plain => div()
                    .text_sm()
                    .text_color(t.text)
                    .child(content)
                    .into_any_element(),
                A2uiTextVariant::Heading => div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text)
                    .child(content)
                    .into_any_element(),
                A2uiTextVariant::Caption => div()
                    .text_xs()
                    .text_color(t.dim)
                    .child(content)
                    .into_any_element(),
                A2uiTextVariant::Code => div()
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(RADIUS_CHIP))
                    .bg(t.code_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .text_xs()
                    .text_color(t.code_fg)
                    .child(content)
                    .into_any_element(),
            }
        }
        A2uiComponentKind::Badge { text, tone } => {
            let label = doc.resolve_string(text);
            let color = tone_color(*tone, t);
            pill(&label, color, t).into_any_element()
        }
        A2uiComponentKind::Progress {
            value,
            max,
            label,
            indeterminate,
        } => {
            let max_val = max.map(|n| n.get()).unwrap_or(100.0).max(0.0001);
            let raw = doc.resolve_number(value);
            let pct = ((raw / max_val) * 100.0).clamp(0.0, 100.0) as f32;
            let bar = Progress::new(SharedString::from(format!("a2ui-prog-{sid}-{cid}")))
                .value(pct)
                .loading(*indeterminate)
                .color(t.accent);
            let mut col = div().flex().flex_col().gap_1().w_full();
            if let Some(bound_label) = label {
                let caption = if *indeterminate {
                    doc.resolve_string(bound_label)
                } else {
                    format!("{} ({:.0}%)", doc.resolve_string(bound_label), pct)
                };
                col = col.child(
                    div()
                        .text_xs()
                        .text_color(t.dim)
                        .child(SharedString::from(caption)),
                );
            }
            col.child(bar).into_any_element()
        }
        A2uiComponentKind::Table {
            columns,
            rows_path,
            static_rows,
        } => {
            let rows = doc.resolve_table_rows(rows_path.as_deref(), static_rows);
            let col_weights: Vec<f32> = columns
                .iter()
                .map(|c| f32::from(c.weight.unwrap_or(1).max(1)))
                .collect();
            let total_weight: f32 = col_weights.iter().copied().sum::<f32>().max(1.0);
            let inner_top_radius = px((RADIUS_CONTROL - 1.0).max(0.0));
            let mut header = div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .rounded_t(inner_top_radius)
                .bg(t.surface_subtle)
                .px_3()
                .py_2();
            for (col, &weight) in columns.iter().zip(col_weights.iter()) {
                header = header.child(
                    div()
                        .w(relative(weight / total_weight))
                        .min_w_0()
                        .pr_2()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.dim)
                        .truncate()
                        .child(SharedString::from(col.header.clone())),
                );
            }
            let mut table = div()
                .w_full()
                .min_w_0()
                .rounded(px(RADIUS_CONTROL))
                .border_1()
                .border_color(t.border_subtle)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header);
            for row in rows {
                let mut line = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .px_3()
                    .py_2();
                for (col, &weight) in columns.iter().zip(col_weights.iter()) {
                    let cell = row
                        .get(&col.key)
                        .map(|v| v.to_display_string())
                        .unwrap_or_default();
                    line = line.child(
                        div()
                            .w(relative(weight / total_weight))
                            .min_w_0()
                            .pr_2()
                            .text_xs()
                            .text_color(t.text)
                            .truncate()
                            .child(SharedString::from(cell)),
                    );
                }
                table = table.child(line);
            }
            table.into_any_element()
        }
        A2uiComponentKind::Button {
            label,
            variant,
            disabled,
            action,
        } => {
            let text = doc.resolve_string(label);
            let is_disabled = doc.resolve_bool(disabled);
            let handler = on_event.clone();
            let sid_owned = sid.clone();
            let cid_owned = cid.clone();
            let action_owned = action.clone();

            let mut button = Button::new(SharedString::from(format!("a2ui-btn-{sid}-{cid}")))
                .with_size(Size::Small)
                .rounded(ButtonRounded::Size(px(RADIUS_CONTROL)))
                .label(text)
                .disabled(is_disabled);
            button = match variant {
                A2uiButtonVariant::Primary => button.primary(),
                A2uiButtonVariant::Secondary => button.custom(
                    ButtonCustomVariant::new(cx)
                        .color(t.btn)
                        .foreground(t.text)
                        .hover(t.btn_hover)
                        .active(t.btn_hover),
                ),
                A2uiButtonVariant::Ghost => button.custom(
                    ButtonCustomVariant::new(cx)
                        .color(gpui_kit::transparent_black())
                        .foreground(t.dim)
                        .hover(t.hover)
                        .active(t.hover),
                ),
                A2uiButtonVariant::Danger => button.custom(
                    ButtonCustomVariant::new(cx)
                        .color(soft(t.bad, 0.10))
                        .foreground(t.bad)
                        .hover(soft(t.bad, 0.18))
                        .active(soft(t.bad, 0.24)),
                ),
            };
            button
                .on_click(move |_, _, cx| {
                    handler(
                        A2uiEvent::ButtonClicked {
                            surface_id: sid_owned.clone(),
                            component_id: cid_owned.clone(),
                            action: action_owned.clone(),
                        },
                        cx,
                    );
                })
                .into_any_element()
        }
        A2uiComponentKind::TextField {
            label, disabled, ..
        } => {
            let is_disabled = doc.resolve_bool(disabled);
            let mut col = div().flex().flex_col().gap_1().w_full();
            if let Some(bound_label) = label {
                col = col.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.dim)
                        .child(SharedString::from(doc.resolve_string(bound_label))),
                );
            }
            if let Some(cached) = cache.input_state(sid, cid) {
                match cached {
                    CachedInput::SingleLine { entity, .. } => {
                        col = col.child(Input::new(entity).small().disabled(is_disabled));
                    }
                    CachedInput::MultiLine { entity, .. } => {
                        col = col.child(Textarea::new(entity).small().disabled(is_disabled));
                    }
                }
            }
            col.into_any_element()
        }
        A2uiComponentKind::CheckBox {
            checked,
            label,
            disabled,
            on_change,
        } => {
            let is_checked = doc.resolve_bool(checked);
            let is_disabled = doc.resolve_bool(disabled);
            let label_text = doc.resolve_string(label);
            let handler = on_event.clone();
            let sid_owned = sid.clone();
            let cid_owned = cid.clone();
            let path_owned = checked.binding_path().map(str::to_owned);
            let action_owned = on_change.clone();

            Checkbox::new(SharedString::from(format!("a2ui-chk-{sid}-{cid}")))
                .label(label_text)
                .checked(is_checked)
                .disabled(is_disabled)
                .on_click(move |next_checked, _, cx| {
                    handler(
                        A2uiEvent::CheckBoxToggled {
                            surface_id: sid_owned.clone(),
                            component_id: cid_owned.clone(),
                            path: path_owned.clone(),
                            checked: *next_checked,
                            action: action_owned.clone(),
                        },
                        cx,
                    );
                })
                .into_any_element()
        }
        A2uiComponentKind::ChoicePicker {
            options,
            selected,
            multiple,
            label,
            disabled,
            on_change,
        } => {
            let active_values = doc.resolve_strings(selected);
            let is_disabled = doc.resolve_bool(disabled);
            let path_owned = selected.binding_path().map(str::to_owned);

            let mut col = div().flex().flex_col().gap_1p5();
            if let Some(bound_label) = label {
                col = col.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.dim)
                        .child(SharedString::from(doc.resolve_string(bound_label))),
                );
            }

            for (idx, opt) in options.iter().enumerate() {
                let is_selected = active_values.iter().any(|v| v == &opt.value);
                let handler = on_event.clone();
                let sid_owned = sid.clone();
                let cid_owned = cid.clone();
                let path_clone = path_owned.clone();
                let opt_val = opt.value.clone();
                let action_clone = on_change.clone();
                let multi = *multiple;

                let control_id = SharedString::from(format!("a2ui-choice-{sid}-{cid}-{idx}"));
                let control: AnyElement = if multi {
                    Checkbox::new(control_id)
                        .label(opt.label.clone())
                        .checked(is_selected)
                        .disabled(is_disabled)
                        .on_click(move |_, _, cx| {
                            handler(
                                A2uiEvent::ChoiceSelected {
                                    surface_id: sid_owned.clone(),
                                    component_id: cid_owned.clone(),
                                    path: path_clone.clone(),
                                    option_value: opt_val.clone(),
                                    multiple: true,
                                    action: action_clone.clone(),
                                },
                                cx,
                            );
                        })
                        .into_any_element()
                } else {
                    Radio::new(control_id)
                        .label(opt.label.clone())
                        .checked(is_selected)
                        .disabled(is_disabled)
                        .on_click(move |_, _, cx| {
                            handler(
                                A2uiEvent::ChoiceSelected {
                                    surface_id: sid_owned.clone(),
                                    component_id: cid_owned.clone(),
                                    path: path_clone.clone(),
                                    option_value: opt_val.clone(),
                                    multiple: false,
                                    action: action_clone.clone(),
                                },
                                cx,
                            );
                        })
                        .into_any_element()
                };
                col = col.child(control);
            }
            col.into_any_element()
        }
    }
}

fn apply_cross_align(div_el: Div, align: Option<A2uiAlign>, default_align: A2uiAlign) -> Div {
    match align.unwrap_or(default_align) {
        A2uiAlign::Start => div_el.items_start(),
        A2uiAlign::Center => div_el.items_center(),
        A2uiAlign::End => div_el.items_end(),
        A2uiAlign::Stretch => div_el,
    }
}

fn tone_color(tone: A2uiTone, t: &Palette) -> Hsla {
    match tone {
        A2uiTone::Neutral => t.dim,
        A2uiTone::Accent => t.accent,
        A2uiTone::Ok => t.ok,
        A2uiTone::Warn => t.warn,
        A2uiTone::Bad => t.bad,
    }
}

fn render_guard_notice(msg: &'static str, t: &Palette) -> AnyElement {
    div()
        .px_2()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .bg(t.warn_bg)
        .text_xs()
        .text_color(t.warn)
        .child(msg)
        .into_any_element()
}
