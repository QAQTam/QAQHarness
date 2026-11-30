
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {

    Core,

    Standard,

    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolModeError {

    #[error("压测档 `{0}` 不属于 V3 工具模式，禁止映射")]
    LoadTestTier(String),

    #[error("未知工具模式 `{0}`")]
    Unknown(String),
}

impl ToolMode {

    pub fn from_runtime_mode(runtime_mode: Option<&str>) -> Result<Self, ToolModeError> {
        let Some(runtime_mode) = runtime_mode.map(str::trim).filter(|mode| !mode.is_empty())
        else {
            return Ok(Self::Standard);
        };
        match runtime_mode {
            "standard" => Ok(Self::Standard),
            "minimal" => Ok(Self::Core),
            "custom" => Ok(Self::Custom),

            "minimal:b" | "minimal:c" => Err(ToolModeError::LoadTestTier(runtime_mode.to_string())),
            other => Err(ToolModeError::Unknown(other.to_string())),
        }
    }

    pub fn is_allowlist_driven(self) -> bool {
        matches!(self, Self::Custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_tiers_map_one_way() {
        assert_eq!(
            ToolMode::from_runtime_mode(None),
            Ok(ToolMode::Standard),
            "空名单 = 标准模式（V2 语义）"
        );
        assert_eq!(
            ToolMode::from_runtime_mode(Some("")),
            Ok(ToolMode::Standard)
        );
        assert_eq!(
            ToolMode::from_runtime_mode(Some(" standard ")),
            Ok(ToolMode::Standard)
        );
        assert_eq!(ToolMode::from_runtime_mode(Some("minimal")), Ok(ToolMode::Core));
        assert_eq!(ToolMode::from_runtime_mode(Some("custom")), Ok(ToolMode::Custom));
    }

    #[test]
    fn load_test_tiers_are_refused_not_folded() {
        for tier in ["minimal:b", "minimal:c"] {
            match ToolMode::from_runtime_mode(Some(tier)) {
                Err(ToolModeError::LoadTestTier(rejected)) => assert_eq!(rejected, tier),
                other => panic!("{tier} 必须被拒绝，实得 {other:?}"),
            }
        }
        assert_eq!(
            ToolMode::from_runtime_mode(Some("turbo")),
            Err(ToolModeError::Unknown("turbo".into()))
        );
    }

    #[test]
    fn only_custom_is_allowlist_driven() {
        assert!(ToolMode::Custom.is_allowlist_driven());
        assert!(!ToolMode::Core.is_allowlist_driven());
        assert!(!ToolMode::Standard.is_allowlist_driven());
    }
}
