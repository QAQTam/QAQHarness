//! 启动栏执行引擎切换器（`ADR-0069`）。
//!
//! `Native` / `AGY (ACP)` 二选一；未探测到 `agy` 时给出明确禁用态，不做假回退。
//! 会话列表中的 ACP 会话由 `backend_badge` 统一给出短标签。

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, div, px};
use qaqh_gpui_kit::kit::{RADIUS_CONTROL, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::{AcpAgentView, MemberBackend};

use crate::daemon::DaemonStore;

/// ACP 后端是否可选用（探测不到或不可用一律禁用）。
pub fn acp_available(agents: &[AcpAgentView], agent_id: &str) -> bool {
    agents.iter().any(|agent| agent.id == agent_id && agent.available)
}

/// 会话列表短标签（ACP 后端给出 `ACP` 徽章，原生会话为空）。
pub fn backend_badge(backend: &MemberBackend) -> Option<&'static str> {
    match backend {
        MemberBackend::Acp { .. } => Some("ACP"),
        MemberBackend::NativeSession => None,
    }
}

/// 启动栏切换器：点击在 `Native` / `agy` 之间切换；不可用时按钮带禁用态样式。
pub fn render(daemon: &DaemonStore, cx: &mut Context<DaemonStore>, t: &Palette) -> AnyElement {
    let use_acp = matches!(&daemon.selected_backend, MemberBackend::Acp { .. });
    let agy_ready = acp_available(&daemon.acp_agents, "agy");
    let label = if use_acp { "引擎：AGY (ACP)" } else { "引擎：原生" };
    let hint = if use_acp && !agy_ready {
        "未检测到 agy，请安装后重试"
    } else if use_acp {
        "外部 Agent 自带模型与账号配额"
    } else {
        "使用本地模型与服务商标配"
    };
    div()
        .id("startup-backend-picker")
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(RADIUS_CONTROL))
        .bg(soft(t.accent, if use_acp { 0.16 } else { 0.08 }))
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(label),
        )
        .child(
            div()
                .text_xs()
                .text_color(if use_acp && !agy_ready { t.warn } else { t.faint })
                .child(hint),
        )
        .on_click(cx.listener(|daemon, _event, _window, cx| {
            let agy_ready = daemon
                .acp_agents
                .iter()
                .any(|agent| agent.id == "agy" && agent.available);
            let next = match &daemon.selected_backend {
                MemberBackend::Acp { .. } => MemberBackend::NativeSession,
                MemberBackend::NativeSession if agy_ready => MemberBackend::Acp {
                    agent_id: "agy".to_string(),
                },
                other => other.clone(),
            };
            daemon.selected_backend = next;
            cx.notify();
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(available: bool) -> AcpAgentView {
        AcpAgentView {
            id: "agy".into(),
            display_name: "AGY (ACP)".into(),
            available,
        }
    }

    #[test]
    fn acp_backend_is_disabled_without_installed_agent() {
        assert!(!acp_available(&[], "agy"));
        assert!(!acp_available(&[agent(false)], "agy"));
        assert!(acp_available(&[agent(true)], "agy"));
    }

    #[test]
    fn badge_marks_only_acp_sessions() {
        assert_eq!(
            backend_badge(&MemberBackend::Acp {
                agent_id: "agy".into()
            }),
            Some("ACP")
        );
        assert_eq!(backend_badge(&MemberBackend::NativeSession), None);
    }
}
