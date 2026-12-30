//! Composer 模型选择器「管理」弹出的居中参数与策略卡片。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, ValueMapping};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    Styled, Subscription, Window, div, px,
};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CARD, RADIUS_CHIP, button, kbd, pill, shadow_popover, soft};
use qaqh_gpui_kit::motion::presence_overlay;
use qaqh_gpui_kit::primitives::{segmented_button, segmented_button_disabled, setting_row};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::ToolMode;

use crate::store::SessionStore;

use super::pickers::token_badge;

/// 模型参数弹窗的惰性表单控件状态（收拢在独立模块，避免向 `store.rs` 散落多字段）。
#[derive(Default)]
pub struct ModelParamsState {
    pub open: bool,
    pub max_output: Option<Entity<InputState>>,
    pub max_output_slider: Option<Entity<SliderState>>,
    max_output_slider_sub: Option<Subscription>,
    pub routing_only: Option<Entity<InputState>>,
    pub custom_tools: Option<Entity<InputState>>,
}

fn slider_bounds(model_max: Option<u32>) -> (u32, u32, u32) {
    let max_limit = model_max.unwrap_or(65_536).max(2_048);
    let min_limit = 512u32.min(max_limit / 2).max(256);
    let step = if max_limit >= 16_384 {
        1_024
    } else if max_limit >= 4_096 {
        512
    } else {
        256
    };
    (min_limit, max_limit, step)
}

fn quantize_slider_tokens(raw: f32, min_limit: u32, max_limit: u32, step: u32) -> u32 {
    let step_f = step.max(1) as f32;
    let snapped = (raw / step_f).round() * step_f;
    (snapped.max(min_limit as f32) as u32).clamp(min_limit, max_limit)
}

/// 打开模型参数卡片并按当前生效模型同步各表单输入与对数滑块。
pub fn open_model_params(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    let effective = store.effective_model_selection();
    let model_def = store
        .catalog
        .as_deref()
        .zip(effective.as_ref())
        .and_then(|(catalog, sel)| {
            catalog
                .providers
                .get(&sel.provider_id)
                .and_then(|p| p.models.get(&sel.model_id))
        });
    let max_out_override = effective
        .as_ref()
        .and_then(|m| m.options.max_output_tokens);
    let max_out_val = max_out_override.map(|n| n.to_string()).unwrap_or_default();
    let routing_only_val = effective
        .as_ref()
        .and_then(|m| m.options.provider_routing.as_ref())
        .map(|r| r.only.join(", "))
        .unwrap_or_default();
    let custom_tools_val = store
        .settings
        .as_ref()
        .map(|s| s.custom_tools.join(", "))
        .unwrap_or_default();

    let max_out_input = match &store.model_params.max_output {
        Some(input) => input.clone(),
        None => {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("模型默认"));
            store.model_params.max_output = Some(input.clone());
            input
        }
    };
    max_out_input.update(cx, |state, cx| state.set_value(&max_out_val, window, cx));

    let (min_limit, max_limit, step) = slider_bounds(model_def.map(|m| m.max_output_tokens));
    let default_target = max_out_override
        .or_else(|| model_def.and_then(|m| m.defaults.max_output_tokens))
        .unwrap_or(max_limit)
        .clamp(min_limit, max_limit);
    let min_f = min_limit as f32;
    let max_f = max_limit as f32;
    let step_f = step as f32;
    let val_f = default_target as f32;

    if let Some(slider) = store.model_params.max_output_slider.clone() {
        slider.update(cx, |state, cx| {
            // 对数映射要求始终满足 min < max，按方向顺序更新边界避免越界断言。
            if max_f > state.max_value() {
                state.set_max(max_f, window, cx);
                state.set_min(min_f, window, cx);
            } else {
                state.set_min(min_f, window, cx);
                state.set_max(max_f, window, cx);
            }
            state.set_step(step_f, window, cx);
            state.set_value(val_f, window, cx);
        });
    } else {
        let slider = cx.new(|_| {
            SliderState::new()
                .min(min_f)
                .max(max_f)
                .step(step_f)
                .mapping(ValueMapping::Logarithmic)
                .default_value(val_f)
        });
        let input_sync = max_out_input.clone();
        let sub = cx.subscribe_in(
            &slider,
            window,
            move |store, slider_entity, event: &SliderEvent, window, cx| {
                let s = slider_entity.read(cx);
                let lo = s.min_value().max(1.0) as u32;
                let hi = s.max_value().max(lo as f32) as u32;
                let (_, _, cur_step) = slider_bounds(Some(hi));
                match *event {
                    SliderEvent::Change(val) => {
                        let tokens = quantize_slider_tokens(val.end(), lo, hi, cur_step);
                        input_sync.update(cx, |input, cx| {
                            input.set_value(tokens.to_string(), window, cx);
                        });
                    }
                    SliderEvent::Release(val) => {
                        let tokens = quantize_slider_tokens(val.end(), lo, hi, cur_step);
                        input_sync.update(cx, |input, cx| {
                            input.set_value(tokens.to_string(), window, cx);
                        });
                        store.patch_max_output_tokens(Some(tokens));
                        cx.notify();
                    }
                }
            },
        );
        store.model_params.max_output_slider = Some(slider);
        store.model_params.max_output_slider_sub = Some(sub);
    }

    let routing_only_input = match &store.model_params.routing_only {
        Some(input) => input.clone(),
        None => {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder("如 tencent/fp8；留空继承默认")
            });
            store.model_params.routing_only = Some(input.clone());
            input
        }
    };
    routing_only_input.update(cx, |state, cx| {
        state.set_value(&routing_only_val, window, cx)
    });

    let custom_tools_input = match &store.model_params.custom_tools {
        Some(input) => input.clone(),
        None => {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("英文逗号分隔"));
            store.model_params.custom_tools = Some(input.clone());
            input
        }
    };
    custom_tools_input.update(cx, |state, cx| {
        state.set_value(&custom_tools_val, window, cx)
    });

    store.model_params.open = true;
    cx.notify();
}

/// Composer 模型选择器「管理」弹出的居中参数与策略卡片（接入 `Presence` 物理进退场动效）。
pub fn model_params_modal(
    store: &SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let presence = presence_overlay(
        "model-params-modal",
        store.model_params.open,
        175,
        window,
        cx,
    );
    if !presence.should_render() {
        return None;
    }
    let p = presence.progress.clamp(0.0, 1.0);

    let settings_meta = store.settings.as_ref();
    let effective_model = store.effective_model_selection();
    let current_model = effective_model.as_ref();
    let is_inherited = settings_meta
        .and_then(|m| m.model_selection.as_ref())
        .is_none();
    let provider_def = store
        .catalog
        .as_deref()
        .zip(current_model)
        .and_then(|(catalog, sel)| catalog.providers.get(&sel.provider_id));
    let model_def = provider_def
        .zip(current_model)
        .and_then(|(provider, sel)| provider.models.get(&sel.model_id));

    let model_text = match current_model {
        Some(m) if is_inherited => format!("{} / {} (继承全局默认)", m.provider_id, m.model_id),
        Some(m) => format!("{} / {}", m.provider_id, m.model_id),
        None => "继承全局默认".to_owned(),
    };
    let ctx_badge = model_def.map(|m| format!("{} ctx", token_badge(m.context_window)));

    let mut rows: Vec<AnyElement> = Vec::new();

    // 1. 当前模型信息
    let model_value = div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.text)
                .truncate()
                .max_w(px(240.))
                .child(model_text),
        )
        .children(ctx_badge.map(|badge| pill(&badge, t.dim, t)))
        .into_any_element();
    rows.push(setting_row("当前模型", "", model_value, t).into_any_element());

    // 2. 推理深度
    if let Some(sel) = current_model {
        let levels = store
            .catalog
            .as_deref()
            .map(|catalog| crate::store::model_effort_levels(catalog, sel))
            .unwrap_or_default();
        if !levels.is_empty() {
            let current_effort = sel.options.reasoning_effort.as_deref();
            let effort_opts: Vec<(Option<String>, String)> =
                std::iter::once((None, "默认".to_owned()))
                    .chain(levels.into_iter().map(|l| (Some(l.clone()), l)))
                    .collect();
            let effort_btns = effort_opts.into_iter().map(|(val, label)| {
                let selected = current_effort == val.as_deref();
                segmented_button(
                    format!("mp-effort-{label}"),
                    label,
                    selected,
                    t,
                    cx.listener(move |store, _, _, cx| {
                        store.patch_effort(val.clone());
                        cx.notify();
                    }),
                )
            });
            rows.push(
                setting_row(
                    "推理深度",
                    "",
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(effort_btns)
                        .into_any_element(),
                    t,
                )
                .into_any_element(),
            );
        }

        // 3. 最大输出 Token（对数滑块 + 精确输入框 + 一键恢复默认）
        if let Some(max_out_input) = &store.model_params.max_output {
            let (min_limit, max_limit, _) = slider_bounds(model_def.map(|m| m.max_output_tokens));
            let has_override = sel.options.max_output_tokens.is_some();
            let slider_for_enter = store.model_params.max_output_slider.clone();
            let slider_for_apply = store.model_params.max_output_slider.clone();
            let slider_for_reset = store.model_params.max_output_slider.clone();
            let input_for_reset = max_out_input.clone();
            let reset_target = model_def
                .and_then(|m| m.defaults.max_output_tokens)
                .unwrap_or(max_limit)
                .clamp(min_limit, max_limit);
            let input_apply = max_out_input.clone();
            let input_enter = max_out_input.clone();
            let slider_row = store.model_params.max_output_slider.as_ref().map(|slider| {
                div()
                    .w(px(230.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Slider::new(slider).accessibility_label("最大输出 Token")),
                    )
                    .child(
                        div()
                            .text_size(px(10.))
                            .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                            .text_color(t.faint)
                            .child(token_badge(max_limit)),
                    )
            });
            let reset_btn = has_override.then(|| {
                div()
                    .id("mp-reset-max-output")
                    .size(px(24.))
                    .rounded(px(RADIUS_CHIP))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(t.hover))
                    .tooltip(|window, cx| Tooltip::new("恢复模型默认上限").build(window, cx))
                    .on_click(cx.listener(move |store, _, window, cx| {
                        store.patch_max_output_tokens(None);
                        input_for_reset.update(cx, |s, cx| s.set_value("", window, cx));
                        if let Some(sl) = &slider_for_reset {
                            sl.update(cx, |s, cx| s.set_value(reset_target as f32, window, cx));
                        }
                        cx.notify();
                    }))
                    .child(
                        Icon::new(IconName::RotateCcw)
                            .with_size(Size::XSmall)
                            .text_color(t.dim),
                    )
            });
            let max_out_ctrl = div()
                .flex()
                .flex_col()
                .items_end()
                .gap_1p5()
                .children(slider_row)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .on_key_down(cx.listener(move |store, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter" {
                                let raw = input_enter.read(cx).value().trim().to_string();
                                if raw.is_empty() {
                                    store.patch_max_output_tokens(None);
                                } else if let Ok(v) = raw.parse::<u32>()
                                    && v > 0
                                {
                                    store.patch_max_output_tokens(Some(v));
                                    if let Some(sl) = &slider_for_enter {
                                        sl.update(cx, |s, cx| {
                                            s.set_value(
                                                v.clamp(min_limit, max_limit) as f32,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                } else {
                                    store.operation_error =
                                        Some("最大输出 Token 必须为正整数".into());
                                }
                                cx.notify();
                            }
                        }))
                        .child(div().w(px(120.)).child(Input::new(max_out_input).small()))
                        .child(button(
                            cx,
                            BtnKind::Soft,
                            "mp-apply-max-output",
                            "应用",
                            t,
                            cx.listener(move |store, _, window, cx| {
                                let raw = input_apply.read(cx).value().trim().to_string();
                                if raw.is_empty() {
                                    store.patch_max_output_tokens(None);
                                } else if let Ok(v) = raw.parse::<u32>()
                                    && v > 0
                                {
                                    store.patch_max_output_tokens(Some(v));
                                    if let Some(sl) = &slider_for_apply {
                                        sl.update(cx, |s, cx| {
                                            s.set_value(
                                                v.clamp(min_limit, max_limit) as f32,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                } else {
                                    store.operation_error =
                                        Some("最大输出 Token 必须为正整数".into());
                                }
                                cx.notify();
                            }),
                        ))
                        .children(reset_btn),
                )
                .into_any_element();
            let desc = format!("拖动或输入，上限 {}", token_badge(max_limit));
            rows.push(setting_row("最大输出 Token", &desc, max_out_ctrl, t).into_any_element());
        }

        // 4. 原生网页搜索(若模型支持)
        if model_def.is_some_and(|m| m.capabilities.native_web_search) {
            let cur_search = sel.options.native_web_search;
            let search_btns = [
                (None, "默认", "mp-web-default"),
                (Some(true), "开启", "mp-web-on"),
                (Some(false), "关闭", "mp-web-off"),
            ]
            .into_iter()
            .map(|(val, label, id)| {
                segmented_button(
                    id.to_owned(),
                    label,
                    cur_search == val,
                    t,
                    cx.listener(move |store, _, _, cx| {
                        store.patch_native_web_search(val);
                        cx.notify();
                    }),
                )
            });
            rows.push(
                setting_row(
                    "原生网页搜索",
                    "",
                    div()
                        .flex()
                        .gap_1()
                        .children(search_btns)
                        .into_any_element(),
                    t,
                )
                .into_any_element(),
            );
        }

        // 4b. OpenRouter 路由覆盖（仅对 OpenRouter 服务商展示）
        if provider_def.is_some_and(|p| {
            qaqh_gpui_wire::profile_vocab::is_openrouter_provider(&sel.provider_id, p)
        }) {
            let default_summary = model_def
                .and_then(|m| m.defaults.provider_routing.as_ref())
                .and_then(qaqh_gpui_wire::profile_vocab::openrouter_routing_summary)
                .map(|s| format!("模型默认: {s}"))
                .unwrap_or_else(|| "逗号分隔；留空继承模型默认".to_owned());

            if let Some(routing_only_input) = &store.model_params.routing_only {
                let parse_only = |raw: &str| -> Vec<String> {
                    raw.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                let input_apply = routing_only_input.clone();
                let input_enter = routing_only_input.clone();
                let routing_ctrl = div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_key_down(cx.listener(move |store, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "enter" {
                            let raw = input_enter.read(cx).value().to_string();
                            store.patch_provider_routing_only(parse_only(&raw));
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .w(px(160.))
                            .child(Input::new(routing_only_input).small()),
                    )
                    .child(button(
                        cx,
                        BtnKind::Soft,
                        "mp-apply-routing-only",
                        "应用",
                        t,
                        cx.listener(move |store, _, _, cx| {
                            let raw = input_apply.read(cx).value().to_string();
                            store.patch_provider_routing_only(parse_only(&raw));
                            cx.notify();
                        }),
                    ))
                    .into_any_element();
                rows.push(
                    setting_row("指定节点 (only)", &default_summary, routing_ctrl, t)
                        .into_any_element(),
                );
            }

            let cur_fallback = sel
                .options
                .provider_routing
                .as_ref()
                .and_then(|r| r.allow_fallbacks);
            let fallback_btns = [
                (None, "默认", "mp-or-fb-default"),
                (Some(true), "允许", "mp-or-fb-allow"),
                (Some(false), "禁止", "mp-or-fb-deny"),
            ]
            .into_iter()
            .map(|(val, label, id)| {
                segmented_button(
                    id.to_owned(),
                    label,
                    cur_fallback == val,
                    t,
                    cx.listener(move |store, _, _, cx| {
                        store.patch_provider_routing_fallback(val);
                        cx.notify();
                    }),
                )
            });
            rows.push(
                setting_row(
                    "回退策略",
                    "禁止时节点不可用直返上游错",
                    div()
                        .flex()
                        .gap_1()
                        .children(fallback_btns)
                        .into_any_element(),
                    t,
                )
                .into_any_element(),
            );
        }
    }

    // 5. 工具策略预设
    let current_tool_mode = settings_meta
        .map(|m| m.tool_mode)
        .unwrap_or(ToolMode::Standard);
    let locked = store.is_tool_mode_locked();
    let tool_btns = [
        (ToolMode::Standard, "标准模式"),
        (ToolMode::Ptc, "PTC 模式"),
    ]
    .into_iter()
    .map(|(preset, label)| {
        segmented_button_disabled(
            format!("mp-tools-{preset:?}"),
            label,
            current_tool_mode == preset,
            locked,
            t,
            cx.listener(move |store, _, _, cx| {
                store.patch_tool_mode(preset);
                cx.notify();
            }),
        )
    });
    rows.push(
        setting_row(
            "工具策略",
            if current_tool_mode == ToolMode::Custom {
                "当前使用自定义工具名单"
            } else {
                ""
            },
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(tool_btns)
                .into_any_element(),
            t,
        )
        .into_any_element(),
    );

    // 6. 自定义工具名单
    if let Some(custom_input) = &store.model_params.custom_tools {
        let input_apply = custom_input.clone();
        let input_enter = custom_input.clone();
        let custom_ctrl = div()
            .flex()
            .items_center()
            .gap_1p5()
            .on_key_down(cx.listener(move |store, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    let names: Vec<String> = input_enter
                        .read(cx)
                        .value()
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if !names.is_empty() {
                        store.patch_custom_tools(names);
                        cx.notify();
                    }
                }
            }))
            .child(div().w(px(180.)).child(Input::new(custom_input).small()))
            .child(button(
                cx,
                BtnKind::Soft,
                "mp-apply-custom-tools",
                "应用",
                t,
                cx.listener(move |store, _, _, cx| {
                    let names: Vec<String> = input_apply
                        .read(cx)
                        .value()
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    if !names.is_empty() {
                        store.patch_custom_tools(names);
                        cx.notify();
                    }
                }),
            ))
            .into_any_element();
        rows.push(setting_row("自定义工具", "英文逗号分隔", custom_ctrl, t).into_any_element());
    }

    let modal_card = div()
        .id("model-params-modal-card")
        .w(px(540.))
        .max_w(gpui_kit::relative(0.92))
        .mt(px((1.0 - p) * 12.0))
        .opacity(p)
        .rounded(px(RADIUS_CARD))
        .bg(t.card)
        .border_1()
        .border_color(t.border)
        .shadow(shadow_popover(t))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(|store, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                store.model_params.open = false;
                cx.notify();
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .child(
            div()
                .px_4()
                .py_3()
                .rounded_t(px(RADIUS_CARD - 1.0))
                .bg(t.surface_subtle)
                .border_b_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::SlidersHorizontal)
                                .with_size(Size::XSmall)
                                .text_color(t.accent),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child("模型参数与策略"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(kbd("Esc", t))
                        .child(
                            div()
                                .id("close-model-params")
                                .role(gpui_kit::Role::Button)
                                .aria_label("关闭模型参数")
                                .size(px(24.))
                                .rounded(px(RADIUS_CHIP))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.hover))
                                .on_click(cx.listener(|store, _, _, cx| {
                                    store.model_params.open = false;
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(IconName::X)
                                        .with_size(Size::XSmall)
                                        .text_color(t.dim),
                                ),
                        ),
                ),
        )
        .child(div().px_4().pb_2().flex().flex_col().children(rows));

    Some(
        div()
            .id("model-params-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .bg(soft(t.scrim, t.scrim.a * p))
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .on_click(cx.listener(|store, _, _, cx| {
                store.model_params.open = false;
                cx.notify();
            }))
            .child(modal_card)
            .into_any_element(),
    )
}
