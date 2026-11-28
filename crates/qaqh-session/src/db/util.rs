//! 共享小工具:毫秒时钟与 postcard BLOB 编解码助手(schema 20 结构化载荷
//! 统一走 postcard,失败即 `DbError::Corrupt`,不静默降级为 NULL)。

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::types::Value as SqlValue;

use super::DbError;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}

/// postcard 编码(业务 BLOB 列统一入口)。
pub fn postcard_encode<T: serde::Serialize>(who: &str, label: &str, value: &T) -> SqlValue {
    postcard::to_stdvec(value)
        .map(SqlValue::Blob)
        .unwrap_or_else(|error| {
            log::error!("[db] {who} {label} postcard encode failed: {error}");
            SqlValue::Null
        })
}

/// postcard 解码(BLOB 列 → 强类型;坏数据 fail-closed)。
pub fn postcard_decode<T: serde::de::DeserializeOwned>(
    who: &str,
    label: &str,
    blob: Option<Vec<u8>>,
) -> Result<Option<T>, DbError> {
    let Some(blob) = blob else {
        return Ok(None);
    };
    postcard::from_bytes(&blob)
        .map(Some)
        .map_err(|error| DbError::Corrupt(format!("{who} {label} postcard decode: {error}")))
}
