
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourceGuardConfigDto {

    pub enabled: bool,

    pub memory_high_bytes: Option<u64>,

    pub memory_max_bytes: Option<u64>,

    pub memory_swap_max_bytes: Option<u64>,

    pub cpu_quota_percent: Option<u8>,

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

    pub fn to_persistent(&self) -> Option<crate::persistent::PersistentResourceGuardConfig> {
        let sanitized = self.clone().sanitized();
        if sanitized == Self::default() {
            return None;
        }
        Some(crate::persistent::PersistentResourceGuardConfig {
            enabled: (!sanitized.enabled).then_some(false),
            memory_high_bytes: sanitized.memory_high_bytes,
            memory_max_bytes: sanitized.memory_max_bytes,
            memory_swap_max_bytes: sanitized.memory_swap_max_bytes,
            cpu_quota_percent: sanitized.cpu_quota_percent,
            oom_score_adj: (sanitized.oom_score_adj != 600).then_some(sanitized.oom_score_adj),
        })
    }
}

pub fn from_persistent(
    persisted: Option<&crate::persistent::PersistentResourceGuardConfig>,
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
        let full: Result<crate::persistent::PersistentConfig, _> = toml::from_str(raw);
        assert!(full.is_err(), "PersistentConfig [exec.resource_guard] 必须拒绝未知键");
    }
}
