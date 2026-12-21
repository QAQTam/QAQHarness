
pub const STANDARD: &str = "standard";

pub const MINIMAL: &str = "minimal";

pub const MINIMAL_B: &str = "minimal:b";

pub const MINIMAL_C: &str = "minimal:c";

pub const CUSTOM: &str = "custom";

pub const PTC: &str = "ptc";

pub const PTC_TOOL_NAME: &str = "run_code";

pub const KNOWN_MODES: &[&str] = &[STANDARD, MINIMAL, MINIMAL_B, MINIMAL_C, CUSTOM, PTC];

pub const MINIMAL_PREFIX: &str = "minimal";

pub fn is_known(mode: &str) -> bool {
    matches!(mode, STANDARD | MINIMAL | MINIMAL_B | MINIMAL_C | CUSTOM | PTC)
}

pub fn is_minimal_family(mode: &str) -> bool {
    mode.starts_with(MINIMAL_PREFIX)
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
}
