//! 执行引擎短标签与可用性判定（`ADR-0069`）。
//!
//! Engine Popover 视图已并入独立 `qaqh_gpui_session::composer`；本模块只保留
//! 壳层名册与配置回执复用的纯数据判定。

use qaqh_protocol::{AcpAgentView, AcpAvailability, MemberBackend};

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

/// 不可用原因（供单测与状态提示使用）。
#[cfg(test)]
pub fn unavailable_reason(agent: &AcpAgentView) -> Option<String> {
    match &agent.availability {
        AcpAvailability::Ready { .. } => None,
        AcpAvailability::NotFound => Some("未检测到可执行文件".to_string()),
        AcpAvailability::Disabled => Some("已停用".to_string()),
        AcpAvailability::ProbeFailed { reason } => Some(format!("握手失败：{reason}")),
    }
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
