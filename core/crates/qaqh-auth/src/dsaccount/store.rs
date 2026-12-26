
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dsaccount::error::{DsCode, DsError};
use crate::oauth::util::now_ms;

pub const STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredAccount {

    pub user_id: String,

    #[serde(default)]
    pub label: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,

    pub inference_origin: String,

    pub credential: String,

    pub saved_at_ms: u64,
}

impl StoredAccount {

    pub fn new(
        user_id: impl Into<String>,
        label: impl Into<String>,
        provider: Option<String>,
        currency: Option<String>,
        inference_origin: impl Into<String>,
        token: &str,
    ) -> Result<Self, DsError> {
        let mut account = Self {
            user_id: user_id.into(),
            label: label.into(),
            provider,
            currency,
            inference_origin: inference_origin.into(),
            credential: String::new(),
            saved_at_ms: 0,
        };
        account.set_token(token)?;
        Ok(account)
    }

    pub fn token_for(&self, inference_origin: &str) -> Result<String, DsError> {
        if self.inference_origin.trim_end_matches('/') != inference_origin.trim_end_matches('/') {
            return Err(DsError::new(
                DsCode::Protocol,
                format!(
                    "本机凭据是给 {} 签发的，不能用于 {inference_origin}（换端点不等于转发凭据）",
                    self.inference_origin
                ),
            ));
        }
        self.token()
    }

    pub fn token(&self) -> Result<String, DsError> {
        let plain = qaqh_config::secrets::unprotect(&self.credential).map_err(|error| {
            DsError::new(
                DsCode::Storage,
                format!("凭据解密失败（本地凭据已损坏，需要重新登录）: {error}"),
            )
        })?;
        String::from_utf8(plain)
            .map_err(|_| DsError::new(DsCode::Storage, "凭据解密后不是合法 UTF-8（视为损坏）"))
    }

    pub fn set_token(&mut self, token: &str) -> Result<(), DsError> {
        self.credential = qaqh_config::secrets::protect(token.as_bytes())
            .map_err(|error| DsError::new(DsCode::Storage, format!("凭据加密失败: {error}")))?;
        self.saved_at_ms = now_ms();
        Ok(())
    }

    pub fn to_public_json(&self) -> Value {
        serde_json::json!({
            "user_id": self.user_id,
            "label": self.label,
            "provider": self.provider,
            "currency": self.currency,
            "inference_origin": self.inference_origin,
            "saved_at_ms": self.saved_at_ms,
            "has_credential": !self.credential.is_empty(),
        })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<StoredAccount>,
}

#[derive(Debug, Clone)]
pub struct AccountStore {
    path: PathBuf,
}

impl AccountStore {

    pub fn default_location() -> Self {
        Self::new(qaqh_config_schema::platform::config_path().with_file_name("deepseek-account.json"))
    }

    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<StoredAccount>, DsError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(DsError::new(
                    DsCode::Storage,
                    format!("读取凭据文件失败: {error}"),
                ));
            }
        };
        if text.trim().is_empty() {
            return Ok(None);
        }
        let file: StoreFile = serde_json::from_str(&text)
            .map_err(|error| DsError::new(DsCode::Storage, format!("凭据文件解析失败: {error}")))?;
        Ok(file.account)
    }

    pub fn save(&self, account: &StoredAccount) -> Result<(), DsError> {
        self.write(&StoreFile {
            version: STORE_VERSION,
            account: Some(account.clone()),
        })
    }

    pub fn clear(&self) -> Result<(), DsError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(DsError::new(
                DsCode::Storage,
                format!("删除凭据文件失败: {error}"),
            )),
        }
    }

    fn write(&self, file: &StoreFile) -> Result<(), DsError> {
        let text = serde_json::to_string_pretty(file)
            .map_err(|error| DsError::new(DsCode::Storage, format!("凭据序列化失败: {error}")))?;

        crate::oauth::store::atomic_write_json(&self.path, &text).map_err(|failure| {
            let message = match failure {
                crate::oauth::store::StoreFailure::CreateDir { reason, .. } => {
                    format!("创建配置目录失败: {reason}")
                }
                crate::oauth::store::StoreFailure::WriteTemp { reason, .. } => {
                    format!("写入凭据失败: {reason}")
                }
                crate::oauth::store::StoreFailure::Rename { reason, .. } => {
                    format!("替换凭据文件失败: {reason}")
                }
            };
            DsError::new(DsCode::Storage, message)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "secret-account-token-value";

    fn store() -> (tempfile::TempDir, AccountStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = AccountStore::new(dir.path().join("deepseek-account.json"));
        (dir, store)
    }

    fn account(origin: &str) -> StoredAccount {
        StoredAccount::new(
            "user-1",
            "测试用户",
            Some("WECHAT".to_string()),
            Some("CNY".to_string()),
            origin,
            TOKEN,
        )
        .expect("构造")
    }

    #[test]
    fn a_missing_file_means_not_signed_in() {
        let (_dir, store) = store();
        assert!(store.load().expect("读").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn round_trip_keeps_the_token_out_of_the_file() {
        let (_dir, store) = store();
        let record = account(crate::dsaccount::protocol::INFERENCE_ORIGIN);
        store.save(&record).expect("保存");

        let raw = std::fs::read_to_string(store.path()).expect("读文件");
        assert!(!raw.contains(TOKEN), "凭据**绝不能**以明文落盘: {raw}");

        let loaded = store.load().expect("读").expect("已登录");
        assert_eq!(loaded.user_id, "user-1");
        assert_eq!(loaded.label, "测试用户");
        assert_eq!(loaded.provider.as_deref(), Some("WECHAT"));
        assert_eq!(
            loaded.token().expect("解密"),
            TOKEN,
            "密文必须可逆（DPAPI/0600 同源）"
        );

        store.save(&loaded).expect("重存");
        assert_eq!(
            store
                .load()
                .expect("读")
                .expect("已登录")
                .token()
                .expect("解密"),
            TOKEN
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_tampered_cipher_is_a_storage_failure_not_a_silent_signed_out() {
        let (_dir, store) = store();
        let mut record = account(crate::dsaccount::protocol::INFERENCE_ORIGIN);
        record.credential = "not-a-real-cipher".to_string();
        store.save(&record).expect("保存");

        let loaded = store.load().expect("读").expect("记录仍在");
        let error = loaded.token().expect_err("解不开必须报错");
        assert_eq!(error.code(), DsCode::Storage);
        assert!(
            !error.requires_reauth(),
            "本地损坏不该直接清凭据（用户可能只是想看一眼为什么）"
        );
    }

    #[test]
    fn a_credential_cannot_be_used_against_another_origin() {
        let record = account(crate::dsaccount::protocol::INFERENCE_ORIGIN);
        assert_eq!(
            record
                .token_for(crate::dsaccount::protocol::INFERENCE_ORIGIN)
                .expect("同 origin"),
            TOKEN
        );

        assert!(record.token_for("https://api.deepseek.com/").is_ok());

        for other in [
            "https://evil.example",
            "http://api.deepseek.com",
            "https://api.deepseek.com/v1",
        ] {
            let error = record.token_for(other).expect_err("换端点必须拒绝");
            assert_eq!(error.code(), DsCode::Protocol, "{other}");
            assert!(!error.requires_reauth(), "{other} 不该被当成凭据失效");
            assert!(!error.message().contains(TOKEN), "错误文案里不得出现凭据");
        }
    }

    #[test]
    fn the_public_projection_carries_neither_the_token_nor_the_cipher() {
        let record = account(crate::dsaccount::protocol::INFERENCE_ORIGIN);
        let text = record.to_public_json().to_string();
        assert!(!text.contains(TOKEN));
        assert!(!text.contains(&record.credential), "密文同样不进投影");
        assert!(text.contains("has_credential"));
    }

    #[test]
    fn clear_removes_the_file_and_is_idempotent() {
        let (_dir, store) = store();
        store
            .save(&account(crate::dsaccount::protocol::INFERENCE_ORIGIN))
            .expect("保存");
        store.clear().expect("清空");
        assert!(store.load().expect("读").is_none());
        store.clear().expect("再清一次也必须成功");

        std::fs::write(store.path(), "   ").expect("写空");
        assert!(store.load().expect("读空").is_none());
    }

    #[test]
    fn a_corrupt_store_file_is_reported_as_damage() {
        let (_dir, store) = store();
        std::fs::write(store.path(), "{ this is not json").expect("写坏");
        let error = store.load().expect_err("坏文件必须报错");
        assert_eq!(error.code(), DsCode::Storage);

        std::fs::write(store.path(), [0xff, 0xfe]).expect("写非 UTF-8");
        let error = store.load().expect_err("非 UTF-8 文件必须报错");
        assert_eq!(error.code(), DsCode::Storage);
    }
}
