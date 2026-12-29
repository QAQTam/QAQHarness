//! 草稿态（主页）专属选择器：工作区目录 Popover 与执行引擎（原生 / ACP）Popover。

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, AnyElement, App, FontWeight, SharedString, WeakEntity, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CHIP, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{AcpAgentView, AcpAvailability, MemberBackend};

use super::pickers::{popover_card, popover_option_row, popover_trigger};
use super::{ComposerEvent, ComposerHandler, WorkspaceOption};

pub(crate) fn workspace_popover(
    workspaces: &[WorkspaceOption],
    active_ws_idx: usize,
    on_event: ComposerHandler,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let ws_label = workspaces
        .get(active_ws_idx)
        .map(|w| w.title.clone())
        .unwrap_or_else(|| "默认工作区".to_owned());
    let ws_short: String = ws_label.chars().take(28).collect();
    let ws_entries: Vec<(usize, String, String)> = workspaces
        .iter()
        .enumerate()
        .map(|(idx, w)| (idx, w.title.clone(), w.path.clone()))
        .collect();
    let t = *t;
    Popover::new("startup-ws-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "startup-ws-btn",
            IconName::Folder,
            ws_short,
            "选择新会话归属的工作区目录",
            &t,
        ))
        .content(move |_state, _window, cx| {
            let popover: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card_box = popover_card(cx, &t, 290.);
            card_box = card_box.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.faint)
                    .child("工作区目录"),
            );
            let mut scroll = div()
                .id("startup-ws-list")
                .max_h(px(260.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_0p5();
            for (idx, title, path) in &ws_entries {
                let idx = *idx;
                let selected = active_ws_idx == idx;
                let on_event = on_event.clone();
                let pop = popover.clone();
                scroll = scroll.child(popover_option_row(
                    SharedString::from(format!("startup-ws-opt-{idx}")),
                    SharedString::from(title.clone()),
                    Some(SharedString::from(path.clone())),
                    selected,
                    true,
                    &t,
                    move |window, cx| {
                        on_event(ComposerEvent::SelectWorkspace(idx), window, cx);
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            let default_selected = active_ws_idx >= ws_entries.len();
            let on_default = on_event.clone();
            let pop_default = popover.clone();
            scroll = scroll.child(popover_option_row(
                "startup-ws-opt-default".into(),
                "默认工作区".into(),
                Some("使用 daemon 默认工作目录".into()),
                default_selected,
                true,
                &t,
                move |window, cx| {
                    on_default(ComposerEvent::SelectWorkspace(usize::MAX), window, cx);
                    let _ = pop_default.update(cx, |state, cx| state.dismiss(window, cx));
                },
            ));
            let on_manage = on_event.clone();
            let pop_manage = popover.clone();
            card_box
                .child(scroll)
                .child(div().my_1().h(px(1.)).bg(t.border_subtle))
                .child(popover_option_row(
                    "startup-ws-manage".into(),
                    "管理工作区…".into(),
                    None,
                    false,
                    true,
                    &t,
                    move |window, cx| {
                        let _ = pop_manage.update(cx, |state, cx| state.dismiss(window, cx));
                        on_manage(ComposerEvent::OpenWorkspacesSettings, window, cx);
                    },
                ))
        })
        .into_any_element()
}

fn unavailable_reason(agent: &AcpAgentView) -> Option<String> {
    match &agent.availability {
        AcpAvailability::Ready { .. } => None,
        AcpAvailability::NotFound => Some("未检测到可执行文件".to_string()),
        AcpAvailability::Disabled => Some("已停用".to_string()),
        AcpAvailability::ProbeFailed { reason } => Some(format!("握手失败：{reason}")),
    }
}

pub(crate) fn hosted_hint(agent_id: &str, agents: &[AcpAgentView], t: &Palette) -> AnyElement {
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

pub(crate) fn backend_popover(
    selected: &MemberBackend,
    agents: &[AcpAgentView],
    on_event: ComposerHandler,
    cx: &App,
    t: &Palette,
) -> AnyElement {
    let current_label = match selected {
        MemberBackend::NativeSession => "原生引擎".to_string(),
        MemberBackend::Acp { agent_id } => {
            let name = agents
                .iter()
                .find(|agent| agent.id == *agent_id)
                .map(|agent| agent.display_name.clone())
                .unwrap_or_else(|| agent_id.clone());
            format!("ACP · {name}")
        }
    };
    let trigger_label: String = current_label.chars().take(22).collect();
    let agents = agents.to_vec();
    let selected = selected.clone();
    let t = *t;
    Popover::new("startup-backend-popover")
        .anchor(Anchor::BottomLeft)
        .appearance(false)
        .trigger(popover_trigger(
            cx,
            "startup-backend-btn",
            IconName::Cpu,
            trigger_label,
            "选择执行引擎",
            &t,
        ))
        .content(move |_state, _window, cx| {
            let pop: WeakEntity<PopoverState> = cx.entity().downgrade();
            let mut card = popover_card(cx, &t, 300.);
            card = card.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.faint)
                    .child("执行引擎"),
            );
            let native_selected = matches!(selected, MemberBackend::NativeSession);
            {
                let on_event = on_event.clone();
                let pop = pop.clone();
                card = card.child(popover_option_row(
                    "startup-engine-native".into(),
                    "原生引擎".into(),
                    Some("使用本地模型与服务商配置".into()),
                    native_selected,
                    true,
                    &t,
                    move |window, cx| {
                        on_event(
                            ComposerEvent::SelectBackend(MemberBackend::NativeSession),
                            window,
                            cx,
                        );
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
                let on_event = on_event.clone();
                let pop = pop.clone();
                let agent_id = agent.id.clone();
                card = card.child(popover_option_row(
                    SharedString::from(format!("startup-engine-acp-{}", agent.id)),
                    SharedString::from(agent.display_name.clone()),
                    Some(SharedString::from(subtitle)),
                    is_selected,
                    ready,
                    &t,
                    move |window, cx| {
                        if !ready {
                            return;
                        }
                        on_event(
                            ComposerEvent::SelectBackend(MemberBackend::Acp {
                                agent_id: agent_id.clone(),
                            }),
                            window,
                            cx,
                        );
                        let _ = pop.update(cx, |state, cx| state.dismiss(window, cx));
                    },
                ));
            }
            let on_cfg = on_event.clone();
            let pop_cfg = pop.clone();
            card.child(div().my_1().h(px(1.)).bg(t.border_subtle))
                .child(popover_option_row(
                    "startup-engine-configure-acp".into(),
                    "配置外部 ACP…".into(),
                    Some("扫描、添加与测试握手".into()),
                    false,
                    true,
                    &t,
                    move |window, cx| {
                        let _ = pop_cfg.update(cx, |state, cx| state.dismiss(window, cx));
                        on_cfg(ComposerEvent::OpenAcpSettings, window, cx);
                    },
                ))
        })
        .into_any_element()
}
