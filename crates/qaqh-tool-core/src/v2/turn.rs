#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnDirective {
    #[default]
    Continue,
    PauseForInteraction,
    TerminateTurn { sealed: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlPlaneCapabilities {
    pub control_plane: bool,
    pub bypass_permission_and_hooks: bool,
}

impl ControlPlaneCapabilities {
    pub const fn control_plane() -> Self {
        Self {
            control_plane: true,
            bypass_permission_and_hooks: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlPlaneKind {
    Ask,
    Handoff,
    SetTitle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlPlaneTool {
    pub name: &'static str,
    pub kind: ControlPlaneKind,
    pub capabilities: ControlPlaneCapabilities,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_directive_continues_the_turn() {
        assert_eq!(TurnDirective::default(), TurnDirective::Continue);
    }

    #[test]
    fn control_plane_capabilities_bypass_hooks_and_permissions() {
        let caps = ControlPlaneCapabilities::control_plane();
        assert!(caps.control_plane);
        assert!(caps.bypass_permission_and_hooks);
        assert!(!ControlPlaneCapabilities::default().control_plane);
    }
}