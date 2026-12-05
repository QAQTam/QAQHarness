//! 工具模式（`Core` / `Standard` / `Custom` / `Ptc`）的线缆枚举与运行时档位映射。
//!
//! 产品档位只有四档；压测档（`minimal:b` / `minimal:c`）**显式拒绝**而不是折叠成
//! 产品档，避免"压测配置悄悄跑成标准模式"这种静默降级（Fail-Closed）。

use serde::{Deserialize, Serialize};

/// 会话工具模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {
    /// 精简核心模式：只暴露最小可用工具集。
    Core,
    /// 标准全量模式：暴露全部已注册工具（无名单时为默认档位）。
    Standard,
    /// 自定义白名单模式：工具集由 [`crate::ToolCatalog`] 的白名单驱动。
    Custom,
    /// 可编程工具调用模式：工作区核心工具折入 `run_code`（`oxc + rquickjs` 沙箱）执行。
    Ptc,
}

/// 运行时档位映射失败原因（[`ToolMode::from_runtime_mode`] 的错误面）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolModeError {
    /// 压测档不属于产品档位，禁止映射。
    #[error("压测档 `{0}` 不属于 V3 工具模式，禁止映射")]
    LoadTestTier(String),
    /// 未知档位字符串。
    #[error("未知工具模式 `{0}`")]
    Unknown(String),
}

impl ToolMode {
    /// 把运行时配置里的档位字符串映射为产品档位。
    ///
    /// `None` / 空白串一律视为 [`ToolMode::Standard`]（V2 语义：空名单 = 标准模式）；
    /// `minimal` 映射 [`ToolMode::Core`]，`custom` 映射 [`ToolMode::Custom`]；
    /// 压测档（`minimal:b` / `minimal:c`）与未知串一律**报错**，不做兜底折叠。
    pub fn from_runtime_mode(runtime_mode: Option<&str>) -> Result<Self, ToolModeError> {
        let Some(runtime_mode) = runtime_mode.map(str::trim).filter(|mode| !mode.is_empty())
        else {
            return Ok(Self::Standard);
        };
        match runtime_mode {
            "standard" => Ok(Self::Standard),
            "minimal" => Ok(Self::Core),
            "custom" => Ok(Self::Custom),
            "ptc" => Ok(Self::Ptc),
            "minimal:b" | "minimal:c" => Err(ToolModeError::LoadTestTier(runtime_mode.to_string())),
            other => Err(ToolModeError::Unknown(other.to_string())),
        }
    }

    /// 工具集是否由白名单驱动（仅 [`ToolMode::Custom`]）。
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
        assert_eq!(ToolMode::from_runtime_mode(Some("ptc")), Ok(ToolMode::Ptc));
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
        assert!(!ToolMode::Ptc.is_allowlist_driven());
    }
}