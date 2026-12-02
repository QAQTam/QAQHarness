#![cfg_attr(not(test), forbid(unsafe_code))]

pub(crate) use qaqh_tool_core::v2::ControlPlaneKind;
use qaqh_tool_core::v2::{ControlPlaneCapabilities, ControlPlaneTool};

pub(crate) const ASK_TOOL_NAME: &str = "ask";

pub(crate) const CONTROL_PLANE_TOOLS: &[ControlPlaneTool] = &[
    ControlPlaneTool {
        name: ASK_TOOL_NAME,
        kind: ControlPlaneKind::Ask,
        capabilities: ControlPlaneCapabilities::control_plane(),
    },
    ControlPlaneTool {
        name: crate::handoff::TOOL_NAME,
        kind: ControlPlaneKind::Handoff,
        capabilities: ControlPlaneCapabilities::control_plane(),
    },
    ControlPlaneTool {
        name: crate::session_title::TOOL_NAME,
        kind: ControlPlaneKind::SetTitle,
        capabilities: ControlPlaneCapabilities::control_plane(),
    },
];

pub(crate) fn control_plane_tool(name: &str) -> Option<ControlPlaneTool> {
    CONTROL_PLANE_TOOLS
        .iter()
        .find(|tool| tool.name == name)
        .copied()
}

pub(crate) fn capabilities_of(name: &str) -> ControlPlaneCapabilities {
    control_plane_tool(name).map_or(ControlPlaneCapabilities::default(), |tool| {
        tool.capabilities
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_plane_tool_bypasses_hooks_and_permissions() {
        for tool in CONTROL_PLANE_TOOLS {
            assert!(tool.capabilities.control_plane, "{}", tool.name);
            assert!(tool.capabilities.bypass_permission_and_hooks, "{}", tool.name);
        }
    }

    #[test]
    fn ordinary_tools_carry_no_control_plane_capability() {
        assert!(!capabilities_of("read").control_plane);
        assert!(!capabilities_of("exec_command").bypass_permission_and_hooks);
    }
}