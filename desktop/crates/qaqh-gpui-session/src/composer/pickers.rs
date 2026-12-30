//! Composer 统一 Popover 选择器（模型 / 推理强度 / 工具模式 / 工作区 / 执行引擎）。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{Disableable, Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Div, FontWeight, SharedString, Styled, WeakEntity, Window, div, px,
};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{ModelSelection, ToolMode};

use super::{Composer, ComposerEvent, ComposerHandler, ComposerMode};

pub(crate) fn token_badge(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else {
        format!("{}k", tokens / 1_000)
    }
}

fn tools_mode_label(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Core => "精简",
        ToolMode::Standard => "标准模式",
        ToolMode::Ptc => "PTC 模式",
        ToolMode::Custom => "自定义",
    }
}

pub(super) fn popover_trigger(
    cx: &App,
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    tooltip: impl Into<SharedString>,
    t: &Palette,
) -> Button {
    Button::new(id)
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .dropdown_caret(true)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(t.surface_subtle)
                .foreground(t.dim)
                .hover(t.hover)
                .active(t.selected),
        )
        .icon(Icon::new(icon).with_size(Size::XSmall).text_color(t.dim))
        .label(label)
        .tooltip(tooltip)
}

pub(super) fn popover_card(cx: &App, t: &Palette, width: f32) -> Div {
    let ui_font =
        qaqh_gpui_kit::fonts::ui_font(&qaqh_gpui_kit::settings::get(cx).typography.ui_font_family);
    div()
        .w(px(width))
        .font(ui_font)
        .rounded(px(RADIUS_POPOVER))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .shadow(shadow_popover(t))
        .p_1p5()
        .flex()
        .flex_col()
        .gap_0p5()
}

pub(super) fn popover_option_row(
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    selected: bool,
    enabled: bool,
    t: &Palette,
    on_pick: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .aria_label(title.clone())
        .aria_selected(selected)
        .flex_shrink_0()
        .px_2()
        .py_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .when(selected, |row| row.bg(t.accent_soft).text_color(t.accent))
        .when(!selected && enabled, |row| {
            row.text_color(t.text).hover(|style| style.bg(t.hover))
        })
        .when(!enabled, |row| row.text_color(t.faint))
        .on_click(move |_, window, cx| on_pick(window, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .truncate()
                        .child(title),
                )
                .children(subtitle.map(|sub| {
                    div()
                        .text_xs()
                        .text_color(if selected {
                            soft(t.accent, 0.85)
                        } else {
                            t.faint
                        })
                        .truncate()
                        .child(sub)
                })),
        )
        .children(selected.then(|| {
            Icon::new(IconName::Check)
                .with_size(Size::XSmall)
                .text_color(t.accent)
        }))
        .into_any_element()
}

pub(crate) fn model_popover(
    composer: &Composer,
    on_event: ComposerHandler,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let is_draft = composer.is_draft();
    let current = if is_draft {
        composer.props.explicit_model.clone()
    } else {
        composer.props.effective_model.clone()
    };
    let label = match (&composer.props.catalog, &current) {
        (Some(catalog), Some(sel)) => catalog
            .providers
            .get(&sel.provider_id)
            .and_then(|p| p.models.get(&sel.model_id))
            .and_then(|m| m.display_name.as_deref())
            .filter(|name| !name.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| sel.model_id.clone()),
        (_, Some(sel)) => sel.model_id.clone(),
        (_, None) if is_draft => "默认模型".to_owned(),
        (_, None) => "选择模型".to_owned(),
    };
    let short_label: String = label.chars().take(24).collect();
    let routing_tip = match (&composer.props.catalog, &composer.props.effective_model) {
        (Some(catalog), Some(sel)) => catalog
            .providers
            .get(&sel.provider_id)
            .filter(|p| qaqh_gpui_wire::profile_vocab::is_openrouter_provider(&sel.provider_id, p))
            .and_then(|p| {
                let effective = sel
                    .options
                    .provider_routing
                    .as_ref()
                    .map(|r| qaqh_config_schema::profile::OpenRouterProviderRouting {
                        only: r.only.clone(),
                        allow_fallbacks: r.allow_fallbacks,
                        order: r.order.clone(),
                        ignore: r.ignore.clone(),
                        require_parameters: r.require_parameters,
                    })
                    .or_else(|| {
                        p.models
                            .get(&sel.model_id)
                            .and_then(|m| m.defaults.provider_routing.clone())
                    });
                effective
                    .as_ref()
                    .and_then(qaqh_gpui_wire::profile_vocab::openrouter_routing_summary)
            }),
        _ => None,
    };
    let base_tip = if is_draft {
        "选择新会话初始模型"
    } else {
        "切换当前会话模型"
    };
    let trigger_tooltip = match routing_tip {
        Some(summary) => format!("{base_tip} · {summary}"),
        None => base_tip.to_owned(),
    };
    let trigger = popover_trigger(
        cx,
        "composer-model-btn",
        IconName::Cpu,
        short_label,
        trigger_tooltip,
        t,
    );

    #[derive(Clone)]
    struct ModelGroup {
        provider_name: String,
        unauthenticated: bool,
        items: Vec<(ModelSelection, String, String)>,
    }
    let groups: Vec<ModelGroup> = composer
        .props
        .catalog
        .as_ref()
        .map(|catalog| {
            catalog
                .providers
                .iter()
                .filter_map(|(pid, provider)| {
                    let mut items = Vec::new();
                    for (mid, model) in &provider.models {
                        let selection = ModelSelection {
                            provider_id: pid.clone(),
                            model_id: mid.clone(),
                            options: Default::default(),
                        };
                        if qaqh_config_schema::profile::resolve_model_selection(
                            catalog,
                            &crate::store::profile_selection(&selection),
                        )
                        .is_ok()
                        {
                            let display = model
                                .display_name
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(mid)
                                .to_owned();
                            let mut ctx = format!("{} ctx", token_badge(model.context_window));
                            if qaqh_gpui_wire::profile_vocab::is_openrouter_provider(pid, provider)
                                && let Some(summary) =
                                    model.defaults.provider_routing.as_ref().and_then(
                                        qaqh_gpui_wire::profile_vocab::openrouter_routing_summary,
                                    )
                            {
                                ctx = format!("{ctx} · {summary}");
                            }
                            items.push((selection, display, ctx));
                        }
                    }
                    (!items.is_empty()).then(|| ModelGroup {
                        provider_name: if provider.name.is_empty() {
                            pid.clone()
                        } else {
                            provider.name.clone()
                        },
                        unauthenticated: composer.provider_account_unauthenticated(pid),
                        items,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let t = *t;
    Popover::new("composer-model-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(trigger)
        .content(move |_state, _window, cx| {
            let popover: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card = popover_card(cx, &t, 280.);
            let manage_row = {
                let on_event = on_event.clone();
                let popover = popover.clone();
                let label = if is_draft {
                    "配置服务商与模型…"
                } else {
                    "管理模型参数与策略"
                };
                div()
                    .pt_1()
                    .mt_1()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .child(
                        div()
                            .id("composer-model-manage")
                            .px_2()
                            .py_1p5()
                            .rounded(px(RADIUS_CHIP))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(t.dim)
                            .hover(move |s| s.bg(t.hover).text_color(t.text))
                            .on_click(move |_, window, cx| {
                                let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
                                on_event(
                                    if is_draft {
                                        ComposerEvent::OpenCatalogSettings
                                    } else {
                                        ComposerEvent::OpenModelParams
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        Icon::new(IconName::SlidersHorizontal)
                                            .with_size(Size::XSmall)
                                            .text_color(t.dim),
                                    )
                                    .child(label),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .with_size(Size::XSmall)
                                    .text_color(t.faint),
                            ),
                    )
            };

            if groups.is_empty() && !is_draft {
                return card
                    .child(
                        div()
                            .px_2()
                            .py_2()
                            .text_xs()
                            .text_color(t.dim)
                            .child("暂无可用模型，请先在设置中配置服务商。"),
                    )
                    .child(manage_row);
            }
            let mut list = div()
                .id("composer-model-list")
                .max_h(px(300.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1();
            if is_draft {
                let on_inherit = on_event.clone();
                let pop_inherit = popover.clone();
                list = list.child(popover_option_row(
                    "composer-model-inherit".into(),
                    "跟随全局默认".into(),
                    Some("继承 daemon 默认配置".into()),
                    current.is_none(),
                    true,
                    &t,
                    move |window, cx| {
                        on_inherit(ComposerEvent::SelectModel(None), window, cx);
                        let _ = pop_inherit.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            for group in &groups {
                list = list
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_2()
                            .pt_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.faint)
                                    .child(group.provider_name.clone()),
                            )
                            .children(group.unauthenticated.then(|| {
                                div().text_size(px(10.)).text_color(t.warn).child("未登录")
                            })),
                    )
                    .children(group.items.iter().map(|(selection, display, ctx)| {
                        let unauthenticated = group.unauthenticated;
                        let is_selected = current.as_ref().is_some_and(|cur| {
                            cur.provider_id == selection.provider_id
                                && cur.model_id == selection.model_id
                        });
                        let subtitle = if unauthenticated {
                            "需先登录对应账号".to_owned()
                        } else {
                            ctx.clone()
                        };
                        let sel = selection.clone();
                        let on_event = on_event.clone();
                        let popover = popover.clone();
                        popover_option_row(
                            SharedString::from(format!(
                                "pick-model-{}-{}",
                                sel.provider_id, sel.model_id
                            )),
                            SharedString::from(display.clone()),
                            Some(SharedString::from(subtitle)),
                            is_selected,
                            true,
                            &t,
                            move |window, cx| {
                                let ev = if unauthenticated {
                                    ComposerEvent::OpenAccess
                                } else {
                                    ComposerEvent::SelectModel(Some(sel.clone()))
                                };
                                on_event(ev, window, cx);
                                let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
                            },
                        )
                    }));
            }
            card = card.child(list).child(manage_row);
            card
        })
        .into_any_element()
}

pub(crate) fn effort_popover(
    composer: &Composer,
    on_event: ComposerHandler,
    cx: &App,
    t: &Palette,
) -> Option<AnyElement> {
    let model = composer.props.effective_model.as_ref();
    let levels: Vec<String> = composer
        .props
        .catalog
        .as_deref()
        .zip(model)
        .map(|(catalog, m)| crate::store::model_effort_levels(catalog, m))
        .unwrap_or_default();
    if composer.is_draft() && levels.is_empty() {
        return None;
    }
    let current_effort = model.and_then(|m| m.options.reasoning_effort.clone());
    let default_effort = composer
        .props
        .catalog
        .as_deref()
        .zip(model)
        .and_then(|(catalog, m)| crate::store::model_default_effort(catalog, m));
    let label = match (&current_effort, &default_effort) {
        (Some(effort), _) => effort.clone(),
        (None, Some(def)) => format!("默认 · {def}"),
        (None, None) => "默认".to_owned(),
    };
    let trigger = popover_trigger(
        cx,
        "composer-effort-btn",
        IconName::Gauge,
        label,
        "选择推理思考深度",
        t,
    );
    let t = *t;
    Some(
        Popover::new("composer-effort-popover")
            .anchor(Anchor::BottomLeft)
            .appearance(false)
            .trigger(trigger)
            .content(move |_state, _window, cx| {
                let popover = cx.entity().downgrade();
                let mut card = popover_card(cx, &t, 180.);
                card = card.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.faint)
                        .child("推理强度"),
                );
                let default_sub = default_effort
                    .as_deref()
                    .map(|def| format!("模型默认 ({def})"));
                let mut options: Vec<(Option<String>, String, Option<String>)> =
                    vec![(None, "默认".to_owned(), default_sub)];
                for level in &levels {
                    options.push((Some(level.clone()), level.clone(), None));
                }
                for (val, text, subtitle) in options {
                    let is_selected = current_effort == val;
                    let on_event = on_event.clone();
                    let popover = popover.clone();
                    card = card.child(popover_option_row(
                        SharedString::from(format!("pick-effort-{text}")),
                        SharedString::from(text),
                        subtitle.map(SharedString::from),
                        is_selected,
                        true,
                        &t,
                        move |window, cx| {
                            on_event(ComposerEvent::SelectEffort(val.clone()), window, cx);
                            let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
                        },
                    ));
                }
                card
            })
            .into_any_element(),
    )
}

pub(crate) fn tools_popover(
    composer: &Composer,
    on_event: ComposerHandler,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let current = composer.props.tool_mode;
    let locked = matches!(
        composer.props.mode,
        ComposerMode::Session {
            tool_mode_locked: true,
            ..
        }
    );
    let trigger = popover_trigger(
        cx,
        "composer-tools-btn",
        IconName::Wrench,
        tools_mode_label(current),
        if composer.is_draft() {
            "选择新会话工具预设"
        } else {
            "切换会话工具模式"
        },
        t,
    );
    if locked {
        return trigger.disabled(true).into_any_element();
    }
    let t = *t;
    Popover::new("composer-tools-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(trigger)
        .content(move |_state, _window, cx| {
            let popover = cx.entity().downgrade();
            let presets = [
                (ToolMode::Standard, "标准模式", "常规逐项调用工程工具"),
                (ToolMode::Ptc, "PTC 模式", "沙箱代码编排批量工具调用"),
            ];
            let mut card = popover_card(cx, &t, 224.);
            card = card.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.faint)
                    .child("工具模式"),
            );
            for (preset, title, desc) in presets {
                let is_selected = current == preset;
                let on_event = on_event.clone();
                let popover = popover.clone();
                card = card.child(popover_option_row(
                    SharedString::from(format!("pick-tools-{preset:?}")),
                    SharedString::from(title),
                    Some(SharedString::from(desc)),
                    is_selected,
                    true,
                    &t,
                    move |window, cx| {
                        on_event(ComposerEvent::SelectToolMode(preset), window, cx);
                        let _ = popover.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            card
        })
        .into_any_element()
}
