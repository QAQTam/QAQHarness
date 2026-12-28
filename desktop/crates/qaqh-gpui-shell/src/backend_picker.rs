//! 启动栏执行引擎选择器（Engine Popover，`ADR-0069`）。
//!
//! 列出 `原生引擎` + 所有已配置的 ACP Agent；不可用项灰态展示原因，底部
//! 「配置外部 ACP…」直接跳转 `SettingsEditor::Acp`。会话列表中的 ACP 会话
//! 由 `backend_badge` 统一给出具体 Agent 短标签。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, AnyElement, Context, SharedString, WeakEntity, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, RADIUS_POPOVER, shadow_popover, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_session::store::SettingsEditor;
use qaqh_protocol::{AcpAgentView, AcpAvailability, MemberBackend};

use crate::daemon::DaemonStore;

/// ACP Agent 是否可选用（`Ready` 且启用；其余状态一律禁用）。
pub fn acp_available(agents: &[AcpAgentView], agent_id: &str) -> bool {
    agents.iter().any(|agent| {
        agent.id == agent_id
            && agent.enabled
            && matches!(agent.availability, AcpAvailability::Ready { .. })
    })
}

/// ACP Agent 短标签（如 `agy` → `AGY`，`my-acp` → `MY ACP`）。
pub fn agent_short_label(agent_id: &str) -> String {
    let joined = agent_id
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        "ACP".to_string()
    } else {
        joined
    }
}

/// 会话列表短标签（ACP 后端给出具体 Agent 短标签，原生会话为空）。
pub fn backend_badge(backend: &MemberBackend) -> Option<String> {
    match backend {
        MemberBackend::Acp { agent_id } => Some(agent_short_label(agent_id)),
        MemberBackend::NativeSession => None,
    }
}

/// 不可用原因（用于 Engine Popover 灰态说明与启动栏提示）。
pub fn unavailable_reason(agent: &AcpAgentView) -> Option<String> {
    match &agent.availability {
        AcpAvailability::Ready { .. } => None,
        AcpAvailability::NotFound => Some("未检测到可执行文件".to_string()),
        AcpAvailability::Disabled => Some("已停用".to_string()),
        AcpAvailability::ProbeFailed { reason } => Some(format!("握手失败：{reason}")),
    }
}

fn trigger(cx: &gpui_kit::App, label: SharedString, t: &Palette) -> Button {
    Button::new("startup-backend-btn")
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
        .icon(
            Icon::new(IconName::Cpu)
                .with_size(Size::XSmall)
                .text_color(t.dim),
        )
        .label(label)
        .tooltip("选择执行引擎")
}

fn option_row(
    id: String,
    title: String,
    subtitle: Option<String>,
    selected: bool,
    enabled: bool,
    t: &Palette,
    on_pick: impl Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(id))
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
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .child(title),
                )
                .children(subtitle.map(|sub| div().text_xs().text_color(t.faint).child(sub))),
        )
        .children(selected.then(|| {
            Icon::new(IconName::Check)
                .with_size(Size::XSmall)
                .text_color(t.accent)
        }))
        .into_any_element()
}

/// 启动栏引擎切换器（Engine Popover）。
pub fn render(
    daemon: &DaemonStore,
    entity: WeakEntity<DaemonStore>,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let current_label = match &daemon.selected_backend {
        MemberBackend::NativeSession => "原生引擎".to_string(),
        MemberBackend::Acp { agent_id } => {
            let name = daemon
                .acp_agents
                .iter()
                .find(|agent| agent.id == *agent_id)
                .map(|agent| agent.display_name.clone())
                .unwrap_or_else(|| agent_id.clone());
            format!("ACP · {name}")
        }
    };
    let trigger_label: String = current_label.chars().take(22).collect();
    let agents = daemon.acp_agents.clone();
    let selected = daemon.selected_backend.clone();
    let palette = *t;
    let subject = entity.clone();
    Popover::new("startup-backend-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(trigger(cx, trigger_label.into(), t))
        .content(move |_state, window, cx| {
            let _ = window;
            let pop: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card = div()
                .w(px(300.))
                .rounded(px(RADIUS_POPOVER))
                .bg(palette.card)
                .border_1()
                .border_color(palette.border)
                .shadow(shadow_popover(&palette))
                .p_1p5()
                .flex()
                .flex_col()
                .gap_0p5();
            card = card.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(palette.faint)
                    .child("执行引擎"),
            );
            let native_selected = matches!(selected, MemberBackend::NativeSession);
            {
                let subject = subject.clone();
                let pop = pop.clone();
                card = card.child(option_row(
                    "startup-engine-native".into(),
                    "原生引擎".into(),
                    Some("使用本地模型与服务商配置".into()),
                    native_selected,
                    true,
                    &palette,
                    move |window, cx| {
                        let _ = subject.update(cx, |daemon, cx| {
                            daemon.selected_backend = MemberBackend::NativeSession;
                            cx.notify();
                        });
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            for agent in &agents {
                let ready =
                    agent.enabled && matches!(agent.availability, AcpAvailability::Ready { .. });
                let is_selected = matches!(
                    &selected,
                    MemberBackend::Acp { agent_id } if agent_id == &agent.id
                );
                let subtitle = match unavailable_reason(agent) {
                    Some(reason) => reason,
                    None => format!("外部 ACP Agent · {}", agent.id),
                };
                let subject = subject.clone();
                let pop = pop.clone();
                let agent_id = agent.id.clone();
                card = card.child(option_row(
                    format!("startup-engine-acp-{}", agent.id),
                    agent.display_name.clone(),
                    Some(subtitle),
                    is_selected,
                    ready,
                    &palette,
                    move |window, cx| {
                        if !ready {
                            return;
                        }
                        let agent_id = agent_id.clone();
                        let _ = subject.update(cx, |daemon, cx| {
                            daemon.selected_backend = MemberBackend::Acp { agent_id };
                            cx.notify();
                        });
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            let subject = subject.clone();
            let pop_clone = pop.clone();
            card = card
                .child(div().my_1().h(px(1.)).bg(palette.border_subtle))
                .child(option_row(
                    "startup-engine-configure-acp".into(),
                    "配置外部 ACP…".into(),
                    Some("扫描、添加与测试握手".into()),
                    false,
                    true,
                    &palette,
                    move |window, cx| {
                        let _ = subject.update(cx, |daemon, cx| {
                            daemon.open_settings(SettingsEditor::Acp, window, cx);
                        });
                        let _ = pop_clone.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            card
        })
        .into_any_element()
}

/// 启动栏选中 ACP 后端时的状态提示（替代本地模型/推理/工具控件）。
pub fn hosted_hint(agent_id: &str, agents: &[AcpAgentView], t: &Palette) -> AnyElement {
    let unavailable = agents
        .iter()
        .find(|agent| agent.id == agent_id)
        .and_then(unavailable_reason);
    let (text, color) = match unavailable {
        Some(reason) => (format!("ACP · {reason}"), t.warn),
        None => ("由外部 Agent 提供模型与工具".to_string(), t.dim),
    };
    div()
        .px_2()
        .py_1()
        .rounded(px(RADIUS_CHIP))
        .bg(soft(color, 0.10))
        .text_xs()
        .text_color(color)
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{AcpAgentOrigin, AcpProbeResultView};

    fn agent(availability: AcpAvailability) -> AcpAgentView {
        AcpAgentView {
            id: "agy".into(),
            display_name: "Antigravity CLI (ACP)".into(),
            command: "agy".into(),
            args: vec!["acp".into()],
            env: vec![],
            enabled: true,
            origin: AcpAgentOrigin::Preset,
            availability,
            last_probe: None::<AcpProbeResultView>,
        }
    }

    #[test]
    fn acp_backend_is_disabled_without_ready_agent() {
        assert!(!acp_available(&[], "agy"));
        assert!(!acp_available(&[agent(AcpAvailability::NotFound)], "agy"));
        assert!(!acp_available(&[agent(AcpAvailability::Disabled)], "agy"));
        assert!(!acp_available(
            &[agent(AcpAvailability::ProbeFailed { reason: "x".into() })],
            "agy"
        ));
        assert!(acp_available(
            &[agent(AcpAvailability::Ready {
                resolved_path: "/usr/bin/agy".into()
            })],
            "agy"
        ));
    }

    #[test]
    fn badge_marks_specific_agent_short_label() {
        assert_eq!(
            backend_badge(&MemberBackend::Acp {
                agent_id: "agy".into()
            }),
            Some("AGY".to_string())
        );
        assert_eq!(
            backend_badge(&MemberBackend::Acp {
                agent_id: "my-acp".into()
            }),
            Some("MY ACP".to_string())
        );
        assert_eq!(backend_badge(&MemberBackend::NativeSession), None);
    }

    #[test]
    fn unavailable_reasons_are_explicit() {
        assert_eq!(
            unavailable_reason(&agent(AcpAvailability::NotFound)).as_deref(),
            Some("未检测到可执行文件")
        );
        assert_eq!(
            unavailable_reason(&agent(AcpAvailability::Disabled)).as_deref(),
            Some("已停用")
        );
        assert_eq!(
            unavailable_reason(&agent(AcpAvailability::ProbeFailed {
                reason: "bad".into()
            }))
            .as_deref(),
            Some("握手失败：bad")
        );
        assert_eq!(
            unavailable_reason(&agent(AcpAvailability::Ready {
                resolved_path: "/x".into()
            })),
            None
        );
    }
}
