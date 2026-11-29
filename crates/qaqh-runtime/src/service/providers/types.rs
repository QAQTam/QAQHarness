//! provider 目录写面的请求 DTO（v4.12 P6-2 自 V2 契约 crate 收敛）。
//!
//! 这两个类型是 **provider.upsert 的入参形状**，不是线缆契约：V3 桥从
//! `Value` 解出它们后立刻进强类型服务方法（`QaqhService::provider_upsert`）。
//! 表/会话设置的方向性 DTO 直接用 `qaqh_ringing_v3`（`SessionSettingsPatch`
//! 等），本模块不复制第二份。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// `provider.upsert` 的整体替换入参（api_key 用三态表达"保留/写新/清除"）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUpsertDto {
    pub name: String,
    pub base_url: String,
    pub wire: qaqh_types::Wire,
    pub credential: qaqh_types::CredentialSource,
    pub headers: BTreeMap<String, String>,
    pub compat: Option<qaqh_types::EndpointCompat>,
    pub api_key: SecretWrite,
}

/// 密钥槽写入三态：`Keep` 保留现有标记、`Set` 写加密槽、`Clear` 删槽。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", content = "value", rename_all = "snake_case")]
pub enum SecretWrite {
    #[default]
    Keep,
    Set(String),
    Clear,
}
