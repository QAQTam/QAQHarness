//! 配置读/写面（`config.load` / `config.save` / 权限档位）。
//!
//! v4.12 P6-1：`config.load` 原先经 `RealBackend` 的 JSON 中继绕道
//! `service_methods` → `service.handle` → JSON Value，再回到 daemon；本模块把
//! 它收口成 `QaqhService` 上的一个方法。
//!
//! v4.12 P6-2：V2 `handlers/system.rs` 里的 `ConfigSave` /
//! `ConfigSetPermissionLevel` 一并搬进来（只保留**活着**的两条：V3 桥的
//! `config.save` 与配置单写口回归测试用的权限档位设置）。内存诊断的
//! start/stop 只服务已删除的 V2 字符串分发面，随之退场。

use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

/// 权威配置读模型（camelCase `ConfigDto`，**未脱敏**）。
///
/// 脱敏是消费端职责（`v3_bridge` 的 `redact`）——把两份脱敏逻辑各写一遍才是
/// 漂移源。
pub(crate) fn load_config() -> Result<qaqh_profile::ConfigDto, String> {
    let cfg = qaqh_config::Config::load().map_err(|error| error.to_string())?;
    // P1-C2：读模型统一走 ConfigDto（camelCase wire + providers 目录内聚到
    // qaqh-config::dto），service 层不再手拼 json。
    Ok(qaqh_config::dto::to_dto(&cfg))
}

impl QaqhService {
    /// `config.load` 的权威 JSON 形状。
    pub fn load_config_json(&self) -> QaqhResult<Value> {
        let dto = load_config().map_err(QaqhError::message)?;
        serde_json::to_value(dto).map_err(|error| QaqhError::message(error))
    }

    /// `config.save`（Merge Patch）：值域校验在 `qaqh-profile` 的 DTO，逐字段
    /// 守卫语义集中在 `qaqh_config::dto::apply_patch`（穷举映射，新增字段未同步
    /// 会编译失败）。单写口 `Config::update` 成功后广播 reload（BUG-001/008）。
    ///
    /// 永不记录 payload：其中可能含 provider 凭据。
    pub async fn save_config_patch(&self, patch: qaqh_profile::ConfigPatch) -> QaqhResult<()> {
        log::info!("[config.save] saving configuration");
        self.update_config_and_reload(move |cfg| qaqh_config::dto::apply_patch(cfg, &patch))
            .await
            .map(|_| ())
            .map_err(QaqhError::message)
    }

    /// 权限档位（1=只读 / 2=工作区写 / 3=跳过权限 / 4=OS 沙箱）。
    pub async fn set_permission_level(&self, level: u8) -> QaqhResult<()> {
        if !(1..=4).contains(&level) {
            return Err(QaqhError::invalid(format!(
                "invalid permission level {level} (must be 1-4: 1=read-only, 2=workspace-write, 3=skip-permissions, 4=os-sandbox)"
            )));
        }
        self.update_config_and_reload(move |cfg| {
            cfg.permission_level = level;
            Ok(())
        })
        .await?;
        log::info!("[config] permission level set to {level}");
        Ok(())
    }

    /// 配置写后广播（所有 config.* / profile.* 写路径共用）。
    ///
    /// 客户端侧的「重拉提示」由前端轮询/焦点刷新兜底;worker 侧重载走
    /// `ReloadConfig` 广播(改配置要作用到活跃 worker,含子代理)。
    async fn notify_config_changed(&self) {
        let failed = self.broadcast_reload_config().await;
        if !failed.is_empty() {
            log::warn!(
                "[config] reload broadcast failed for: {}",
                failed.join("; ")
            );
        }
    }

    /// 单写口：`Config::update`（阻塞磁盘写）成功后广播 reload（BUG-001/008）。
    pub(crate) async fn update_config_and_reload<F>(
        &self,
        mutate: F,
    ) -> QaqhResult<qaqh_config::Config>
    where
        F: FnOnce(&mut qaqh_config::Config) -> Result<(), String> + Send + 'static,
    {
        let config = tokio::task::spawn_blocking(move || qaqh_config::Config::update(mutate))
            .await
            .map_err(|error| QaqhError::message(format!("config update task: {error}")))?
            .map_err(QaqhError::message)?;
        self.notify_config_changed().await;
        Ok(config)
    }
}
