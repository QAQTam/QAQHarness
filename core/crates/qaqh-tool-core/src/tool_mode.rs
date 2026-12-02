
pub const STANDARD: &str = "standard";

pub const MINIMAL: &str = "minimal";

pub const MINIMAL_B: &str = "minimal:b";

pub const MINIMAL_C: &str = "minimal:c";

pub const CUSTOM: &str = "custom";

pub const KNOWN_MODES: &[&str] = &[STANDARD, MINIMAL, MINIMAL_B, MINIMAL_C, CUSTOM];

pub const MINIMAL_PREFIX: &str = "minimal";

pub const MINIMAL_TOOLS: &[&str] = &[
    "exec_command",
    "write_stdin",
    "write",
    "edit",
    "read",
    "glob",
    "grep",
    "confirm_apply",
];

pub const MINIMAL_TOOLS_B: &[&str] = &[
    "exec_command",
    "write_stdin",
    "edit",
    "glob",
    "grep",
    "read",
    "confirm_apply",
];

pub const MINIMAL_TOOLS_C: &[&str] = &[
    "exec_command",
    "write_stdin",
    "edit",
    "glob",
    "confirm_apply",
];

pub const STANDARD_DIRECT_TOOLS: &[&str] = &[
    "read",
    "write",
    "edit",
    "apply_patch",
    "grep",
    "glob",
    "exec_command",
    "write_stdin",
    "todo_write",
    "todo_update",
    "skill_list",
    "tool_search",
    "tool_call",
];

pub fn is_known(mode: &str) -> bool {
    matches!(mode, STANDARD | MINIMAL | MINIMAL_B | MINIMAL_C | CUSTOM)
}

pub fn is_minimal_family(mode: &str) -> bool {
    mode.starts_with(MINIMAL_PREFIX)
}

pub fn preset_tools(mode: &str) -> Option<&'static [&'static str]> {
    match mode {
        MINIMAL => Some(MINIMAL_TOOLS),
        MINIMAL_B => Some(MINIMAL_TOOLS_B),
        MINIMAL_C => Some(MINIMAL_TOOLS_C),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_modes_cover_the_persisted_contract() {
        for mode in KNOWN_MODES {
            assert!(is_known(mode), "{mode} should be known");
        }
        assert!(!is_known("turbo"));
        assert!(!is_known("minimal:future"));
    }

    #[test]
    fn preset_tools_are_stable_and_complete() {
        assert_eq!(preset_tools(MINIMAL), Some(MINIMAL_TOOLS));
        assert_eq!(preset_tools(MINIMAL_B), Some(MINIMAL_TOOLS_B));
        assert_eq!(preset_tools(MINIMAL_C), Some(MINIMAL_TOOLS_C));
        assert_eq!(preset_tools(STANDARD), None);
        assert_eq!(preset_tools(CUSTOM), None);
        assert_eq!(preset_tools(""), None);
    }
}
