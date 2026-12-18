//! 会话内 ACP 动态控件（模型/模式/思考深度/其他配置项）。
//!
//! 严格按后端下发的 `AcpSessionOptionsView` 渲染：Agent 未暴露的动态选项一律不伪造，
//! 只显示只读胶囊 `ACP · <agent>（外部托管）`。控件点击经 `SessionStore` 路由到
//! `SetAcpMode` / `SetAcpConfigOption` 命令。

use gpui_kit::prelude::*;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::assets::IconName;
use gpui_kit::{AnyElement, App, Div, SharedString, WeakEntity, Window, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{
    AcpConfigOptionView, AcpConfigValue, AcpOptionCategory, AcpOptionKindView, AcpSessionOptionsView,
    MemberBackend,
};

use crate::store::SessionStore;

fn popover_trigger(
    cx: &App,
    id: &'static str,
    icon: IconName,
    label: impl Into<SharedString>,
    tooltip: &'static str,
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

fn popover_card(t: &Palette, width: f32) -> Div {
    div()
        .w(px(width))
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

fn popover_option_row(
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    selected: bool,
    t: &Palette,
    on_pick: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px_2()
        .py_1p5()
        .rounded(px(RADIUS_CHIP))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor_pointer()
        .when(selected, |row| row.bg(t.accent_soft).text_color(t.accent))
        .when(!selected, |row| {
            row.text_color(t.text).hover(|style| style.bg(t.hover))
        })
        .on_click(move |_, window, cx| on_pick(window, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(title),
                )
                .children(subtitle.map(|sub| {
                    div()
                        .text_xs()
                        .text_color(t.faint)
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

fn category_icon(category: AcpOptionCategory) -> IconName {
    match category {
        AcpOptionCategory::Model => IconName::Cpu,
        AcpOptionCategory::Mode => IconName::SlidersHorizontal,
        AcpOptionCategory::ThoughtLevel => IconName::Brain,
        AcpOptionCategory::Other => IconName::Settings,
    }
}

fn acp_label(agent_id: &str) -> String {
    let upper = agent_id
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    if upper.is_empty() {
        "ACP".to_owned()
    } else {
        upper
    }
}

fn select_popover(
    _store: &SessionStore,
    entity: WeakEntity<SessionStore>,
    pop_scope: Option<WeakEntity<PopoverState>>,
    option: &AcpConfigOptionView,
    current_value: &str,
    choices: &[qaqh_protocol::AcpSelectChoiceView],
    cx: &gpui_kit::App,
    t: &Palette,
) -> AnyElement {
    let current_label = choices
        .iter()
        .find(|choice| choice.value == current_value)
        .map(|choice| choice.name.clone())
        .unwrap_or_else(|| current_value.to_string());
    let label: String = current_label.chars().take(18).collect();
    let short: String = label.chars().take(24).collect();
    let id: &'static str = match option.category {
        AcpOptionCategory::Model => "composer-acp-model-btn",
        AcpOptionCategory::Mode => "composer-acp-mode-btn",
        AcpOptionCategory::ThoughtLevel => "composer-acp-thought-btn",
        AcpOptionCategory::Other => "composer-acp-option-btn",
    };
    let popover_id: &'static str = match option.category {
        AcpOptionCategory::Model => "composer-acp-model-popover",
        AcpOptionCategory::Mode => "composer-acp-mode-popover",
        AcpOptionCategory::ThoughtLevel => "composer-acp-thought-popover",
        AcpOptionCategory::Other => "composer-acp-option-popover",
    };
    let header = option.name.clone();
    let option_id = option.id.clone();
    let choices = choices.to_vec();
    let current_value = current_value.to_string();
    let entity = entity.clone();
    let _ = &pop_scope;
    let palette = *t;
    Popover::new(popover_id)
        .anchor(gpui_kit::Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            id,
            category_icon(option.category),
            short,
            "ACP 会话配置",
            t,
        ))
        .content(move |state, window, cx| {
            let pop = cx.entity().downgrade();
            let _ = state;
            let mut card = popover_card(&palette, 240.);
            card = card.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.faint)
                    .child(header.clone()),
            );
            for choice in &choices {
                let selected = choice.value == current_value;
                let w = entity.clone();
                let pop = pop.clone();
                let config_id = option_id.clone();
                let value = choice.value.clone();
                let row_id = SharedString::from(format!("acp-opt-{}-{}", option_id, choice.value));
                let subtitle = choice
                    .description
                    .clone()
                    .or_else(|| choice.group.clone())
                    .map(SharedString::from);
                card = card.child(popover_option_row(
                    row_id,
                    SharedString::from(choice.name.clone()),
                    subtitle,
                    selected,
                    &palette,
                    move |window, cx| {
                        let config_id = config_id.clone();
                        let value = value.clone();
                        let _ = w.update(cx, |store, cx| {
                            store.send_set_acp_config_option(
                                config_id,
                                AcpConfigValue::Select(value),
                            );
                            cx.notify();
                        });
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                        let _ = window;
                    },
                ));
            }
            let _ = window;
            card
        })
        .into_any_element()
}

fn mode_popover(
    store: &SessionStore,
    entity: WeakEntity<SessionStore>,
    pop_scope: Option<WeakEntity<PopoverState>>,
    mode_state: &qaqh_protocol::AcpModeStateView,
    cx: &gpui_kit::App,
    t: &Palette,
) -> AnyElement {
    let current = mode_state
        .available_modes
        .iter()
        .find(|mode| mode.id == mode_state.current_mode_id)
        .map(|mode| mode.name.clone())
        .unwrap_or_else(|| mode_state.current_mode_id.clone());
    let short: String = current.chars().take(18).collect();
    let modes = mode_state.available_modes.clone();
    let current_id = mode_state.current_mode_id.clone();
    let _ = store;
    let palette = *t;
    let modes = modes.clone();
    let current_id = current_id.clone();
    Popover::new("composer-acp-mode-popover")
        .anchor(gpui_kit::Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "composer-acp-mode-btn",
            IconName::SlidersHorizontal,
            short,
            "ACP 会话模式",
            t,
        ))
        .content(move |_state, _window, cx| {
            let pop = cx.entity().downgrade();
            let mut card = popover_card(&palette, 240.);
            card = card.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.faint)
                    .child("模式"),
            );
            for mode in &modes {
                let selected = mode.id == current_id;
                let w = entity.clone();
                let pop = pop.clone();
                let value = mode.id.clone();
                card = card.child(popover_option_row(
                    SharedString::from(format!("acp-mode-{}", mode.id)),
                    SharedString::from(mode.name.clone()),
                    mode.description.clone().map(SharedString::from),
                    selected,
                    &palette,
                    move |window, cx| {
                        let value = value.clone();
                        let _ = w.update(cx, |store, cx| {
                            store.send_set_acp_mode(value);
                            cx.notify();
                        });
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                        let _ = window;
                    },
                ));
            }
            let _ = pop_scope;
            card
        })
        .into_any_element()
}

fn boolean_toggle(
    store: &SessionStore,
    entity: WeakEntity<SessionStore>,
    option: &AcpConfigOptionView,
    value: bool,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let label = format!(
        "{} · {}",
        option.name,
        if value { "开" } else { "关" }
    );
    let short: String = label.chars().take(20).collect();
    let id = SharedString::from(format!("acp-bool-{}", option.id));
    let config_id = option.id.clone();
    let entity = entity.clone();
    let _ = store;
    Button::new(id)
        .with_size(Size::XSmall)
        .rounded(ButtonRounded::Size(px(RADIUS_CHIP)))
        .compact()
        .custom(
            ButtonCustomVariant::new(cx)
                .color(if value { soft(t.accent, 0.16) } else { t.surface_subtle })
                .foreground(if value { t.accent } else { t.dim })
                .hover(t.hover)
                .active(t.selected),
        )
        .label(short)
        .on_click(move |_, window, cx| {
            let config_id = config_id.clone();
            let next = !value;
            let _ = entity.update(cx, |store, cx| {
                store.send_set_acp_config_option(config_id, AcpConfigValue::Boolean(next));
                cx.notify();
            });
            let _ = window;
        })
        .into_any_element()
}

/// 为 ACP 会话底栏渲染动态控件：
/// - `acp_options` 含 `modes` / `config_options` 时按类别渲染下拉或开关；
/// - 为空时显示只读胶囊 `ACP · <agent>（外部托管）`。
pub fn render(
    store: &SessionStore,
    entity: WeakEntity<SessionStore>,
    cx: &mut App,
    t: &Palette,
) -> AnyElement {
    let agent_label = match &store.backend {
        MemberBackend::Acp { agent_id } => acp_label(agent_id),
        MemberBackend::NativeSession => "ACP".to_owned(),
    };
    let Some(options) = store.acp_options.as_ref().filter(|o| !o.is_empty()) else {
        return div()
            .px_2()
            .py_0p5()
            .rounded(px(RADIUS_CHIP))
            .bg(t.surface_subtle)
            .text_xs()
            .text_color(t.dim)
            .child(format!("ACP · {agent_label}（外部托管）"))
            .into_any_element();
    };
    let mut controls = div().flex().items_center().gap_1p5();
    for option in &options.config_options {
        match &option.kind {
            AcpOptionKindView::Select {
                current_value,
                options: choices,
            } => {
                controls = controls.child(select_popover(
                    store,
                    entity.clone(),
                    None,
                    option,
                    current_value,
                    choices,
                    cx,
                    t,
                ));
            }
            AcpOptionKindView::Boolean { current_value } => {
                controls = controls.child(boolean_toggle(
                    store,
                    entity.clone(),
                    option,
                    *current_value,
                    cx,
                    t,
                ));
            }
        }
    }
    if let Some(modes) = &options.modes {
        controls = controls.child(mode_popover(store, entity.clone(), None, modes, cx, t));
    }
    controls.into_any_element()
}

/// 原生会话底栏分区提示：当切到 ACP 时告诉用户由外部 Agent 托管。
pub fn hosted_capsule(agent_id: &str, t: &Palette) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .text_xs()
        .text_color(t.dim)
        .child(format!("外部 Agent 托管 · {}", acp_label(agent_id)))
}

/// 解析当前可用选项（供单测与外部引用）。
pub fn visible_options(
    backend: &MemberBackend,
    options: Option<&AcpSessionOptionsView>,
) -> (bool, Vec<AcpOptionCategory>) {
    let is_acp = matches!(backend, MemberBackend::Acp { .. });
    let categories = match (is_acp, options) {
        (true, Some(options)) => options
            .config_options
            .iter()
            .map(|option| option.category)
            .collect(),
        _ => Vec::new(),
    };
    (is_acp, categories)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_session_hides_acp_options() {
        let (is_acp, categories) = visible_options(&MemberBackend::NativeSession, None);
        assert!(!is_acp);
        assert!(categories.is_empty());
    }

    #[test]
    fn acp_session_exposes_model_mode_thought_categories() {
        let options = AcpSessionOptionsView {
            modes: Some(qaqh_protocol::AcpModeStateView {
                current_mode_id: "code".into(),
                available_modes: vec![],
            }),
            config_options: vec![
                AcpConfigOptionView {
                    id: "model".into(),
                    name: "Model".into(),
                    description: None,
                    category: AcpOptionCategory::Model,
                    kind: AcpOptionKindView::Select {
                        current_value: "m1".into(),
                        options: vec![],
                    },
                },
                AcpConfigOptionView {
                    id: "thought".into(),
                    name: "Thought".into(),
                    description: None,
                    category: AcpOptionCategory::ThoughtLevel,
                    kind: AcpOptionKindView::Select {
                        current_value: "high".into(),
                        options: vec![],
                    },
                },
            ],
        };
        let backend = MemberBackend::Acp {
            agent_id: "agy".into(),
        };
        let (is_acp, categories) = visible_options(&backend, Some(&options));
        assert!(is_acp);
        assert_eq!(
            categories,
            vec![AcpOptionCategory::Model, AcpOptionCategory::ThoughtLevel]
        );
        assert_eq!(acp_label("agy"), "AGY");
        assert_eq!(acp_label("my-acp-cli"), "MY ACP CLI");
        assert_eq!(acp_label(""), "ACP");
    }
}
