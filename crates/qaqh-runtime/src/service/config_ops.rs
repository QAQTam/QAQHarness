//! `config.load` 的强类型直连面。
//!
//! v4.12 P6-1：`v3_bridge` 原先经 `RealBackend` 的 JSON 中继绕道
//! `service_methods` → `service.handle` → JSON Value，再回到 daemon。
//! 本模块把读配置收口成 `QaqhService` 上的一个方法，daemon 直接调用。

use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

impl QaqhService {
    /// `config.load` 的权威 JSON 形状（camelCase `ConfigDto`，**未脱敏**）。
    ///
    /// 与 `service.handle("config.load")` 逐字段同源：两者都取
    /// [`super::stats::load_config`]，本模块不另立字段表。脱敏是消费端职责
    /// （`v3_bridge` 的 `redact`）——把两份脱敏逻辑各写一遍才是漂移源。
    pub fn load_config_json(&self) -> QaqhResult<Value> {
        let dto = super::stats::load_config().map_err(|error| QaqhError::message(error))?;
        serde_json::to_value(dto).map_err(|error| QaqhError::message(error))
    }
}
