//! D1-2 层 2 配置面（ADR-0051）：`[exec.resource_guard]` 段的解析与校验。
//!
//! 解析与校验全部在本模块（`config.rs` 上帝文件仅 ≤10 行薄接线）；缺省值
//! 即安全默认（enabled=true、oom_score_adj=600 clamp 500..=700、阈值走
//! 自动公式）。

use serde::{Deserialize, Serialize};

/// `[exec.resource_guard]` 段（config.toml / persisted DTO 同形）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceGuardConfigDto {
    /// 缺省 true：Linux systemd 可用时生效 scope；Windows 恒可用 Job。
    pub enabled: bool,
    /// `None` = 自动公式（`max(512 MiB, min(60% * total, total − 2 GiB))`）。
    pub memory_high_bytes: Option<u64>,
    /// `None` = 自动公式（`max(768 MiB, min(75% * total, total − 1200 MiB))`）。
    pub memory_max_bytes: Option<u64>,
    /// `None` = 默认 512 MiB（`0` = 禁用 swap，防大 swap 掩盖硬斩杀）。
    pub memory_swap_max_bytes: Option<u64>,
    /// 可选 CPUQuota 百分比（1..=100）。
    pub cpu_quota_percent: Option<u8>,
    /// 装载期 clamp 500..=700（非特权进程内核允许的单向窗口）。
    pub oom_score_adj: i32,
}

impl Default for ResourceGuardConfigDto {
    fn default() -> Self {
        Self {
            enabled: true,
            memory_high_bytes: None,
            memory_max_bytes: None,
            memory_swap_max_bytes: None,
            cpu_quota_percent: None,
            oom_score_adj: 600,
        }
    }
}

impl ResourceGuardConfigDto {
    /// 解析校验：clamp `oom_score_adj` 与 `cpu_quota_percent`（越界值收敛进
    /// 合法窗口——护栏是加固层，宁可收敛不放弃）。
    pub fn sanitized(self) -> Self {
        Self {
            enabled: self.enabled,
            memory_high_bytes: self.memory_high_bytes,
            memory_max_bytes: self.memory_max_bytes,
            memory_swap_max_bytes: self.memory_swap_max_bytes,
            cpu_quota_percent: self.cpu_quota_percent.map(|p| p.clamp(1, 100)),
            oom_score_adj: self.oom_score_adj.clamp(500, 700),
        }
    }

    /// 转换为持久化 DTO；全缺省返回 `None` 避免污染未声明配置的 `config.toml`。
    pub fn to_persistent(&self) -> Option<qaqh_types::PersistentResourceGuardConfig> {
        let sanitized = self.clone().sanitized();
        if sanitized == Self::default() {
            return None;
        }
        Some(qaqh_types::PersistentResourceGuardConfig {
            enabled: (!sanitized.enabled).then_some(false),
            memory_high_bytes: sanitized.memory_high_bytes,
            memory_max_bytes: sanitized.memory_max_bytes,
            memory_swap_max_bytes: sanitized.memory_swap_max_bytes,
            cpu_quota_percent: sanitized.cpu_quota_percent,
            oom_score_adj: (sanitized.oom_score_adj != 600).then_some(sanitized.oom_score_adj),
        })
    }
}

/// 持久化 `[exec.resource_guard]` → 运行时配置 DTO（含缺省合并与装载期 clamp）。
pub fn from_persistent(
    persisted: Option<&qaqh_types::PersistentResourceGuardConfig>,
) -> ResourceGuardConfigDto {
    let Some(persisted) = persisted else {
        return ResourceGuardConfigDto::default();
    };
    ResourceGuardConfigDto {
        enabled: persisted.enabled.unwrap_or(true),
        memory_high_bytes: persisted.memory_high_bytes,
        memory_max_bytes: persisted.memory_max_bytes,
        memory_swap_max_bytes: persisted.memory_swap_max_bytes,
        cpu_quota_percent: persisted.cpu_quota_percent,
        oom_score_adj: persisted.oom_score_adj.unwrap_or(600),
    }
    .sanitized()
}

#[cfg(test)]
mod resource_guard_config_tests {
    use super::ResourceGuardConfigDto;

    /// 反证：越界 `oom_score_adj` 装载期 clamp 500..=700（旧实现若直传会导致
    /// 非特权写 `oom_score_adj` 被内核拒绝且无护栏）。
    #[test]
    fn oom_score_adj_clamped_on_load() {
        let low = ResourceGuardConfigDto {
            oom_score_adj: 100,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(low.oom_score_adj, 500);
        let high = ResourceGuardConfigDto {
            oom_score_adj: 999,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(high.oom_score_adj, 700);
        let default = ResourceGuardConfigDto::default();
        assert_eq!(default.oom_score_adj, 600, "缺省 600");
        assert!(default.enabled, "缺省 enabled=true");
    }

    /// cpu_quota 越界收敛 1..=100；未知键 Fail-Closed 拒绝。
    #[test]
    fn cpu_quota_clamped_and_unknown_keys_denied() {
        let sanitized = ResourceGuardConfigDto {
            cpu_quota_percent: Some(250),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(sanitized.cpu_quota_percent, Some(100));
        let raw = "[exec.resource_guard]\nnope = 1\n";
        let parsed: Result<ResourceGuardConfigDto, _> = toml::from_str(raw);
        assert!(parsed.is_err(), "deny_unknown_fields 必须拒绝未知键");
        let full: Result<qaqh_types::PersistentConfig, _> = toml::from_str(raw);
        assert!(full.is_err(), "PersistentConfig [exec.resource_guard] 必须拒绝未知键");
    }
}
