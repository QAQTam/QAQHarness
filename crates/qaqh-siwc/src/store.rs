
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{SiwcCode, SiwcError};
use qaqh_oauth_core::util::now_ms;

const FILE_NAME: &str = "chatgpt-auth.json";
const STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "qaqh/"))]
#[serde(rename_all = "snake_case")]
pub enum ProfileStatus {

    Connected,

    ReauthRequired,

    Disconnected,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earliest_refresh_at_ms: Option<u64>,
}

impl TokenSet {
    pub fn expires_within(&self, now_ms: u64, window_ms: u64) -> bool {
        self.expires_at_ms
            .map(|at| at <= now_ms.saturating_add(window_ms))
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProfile {
    pub id: String,
    pub label: String,
    pub status: ProfileStatus,

    pub client_id: String,

    pub host_id: String,
    pub subject: String,
    pub issuer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default)]
    pub scopes: Vec<String>,
    pub saved_at_ms: u64,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) credentials: Option<String>,

    #[serde(default, skip_serializing_if = "is_false")]
    pub pending_refresh: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl StoredProfile {

    pub fn sharing(&self) -> bool {
        self.status == ProfileStatus::Connected
            && self.credentials.is_some()
            && self.has_sharing_scope()
    }

    pub fn has_sharing_scope(&self) -> bool {
        self.scopes
            .iter()
            .any(|s| s == crate::protocol::SHARING_SCOPE)
    }

    pub fn has_credentials(&self) -> bool {
        self.credentials.is_some()
    }

    pub fn token_set(&self) -> Result<Option<TokenSet>, SiwcError> {
        let Some(cipher) = &self.credentials else {
            return Ok(None);
        };
        let plain = qaqh_config::secrets::unprotect(cipher)
            .map_err(|e| SiwcError::new(SiwcCode::StoreFailure, format!("凭据解密失败: {e}")))?;
        let text = String::from_utf8(plain)
            .map_err(|_| SiwcError::new(SiwcCode::StoreFailure, "凭据明文非 UTF-8".to_string()))?;
        let set: TokenSet = serde_json::from_str(&text)
            .map_err(|e| SiwcError::new(SiwcCode::StoreFailure, format!("凭据形状非法: {e}")))?;
        Ok(Some(set))
    }

    pub fn set_token_set(&mut self, set: &TokenSet) -> Result<(), SiwcError> {
        let text = serde_json::to_string(set)
            .map_err(|e| SiwcError::new(SiwcCode::StoreFailure, format!("凭据序列化失败: {e}")))?;
        self.credentials =
            Some(qaqh_config::secrets::protect(text.as_bytes()).map_err(|e| {
                SiwcError::new(SiwcCode::StoreFailure, format!("凭据加密失败: {e}"))
            })?);
        self.saved_at_ms = now_ms();
        Ok(())
    }

    pub fn clear_credentials(&mut self, status: ProfileStatus) {
        self.credentials = None;
        self.pending_refresh = false;
        self.scopes.clear();
        self.status = status;
        self.saved_at_ms = now_ms();
    }

    pub fn to_public_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "id": self.id,
            "label": self.label,
            "status": self.status,
            "sharing": self.sharing(),
            "clientId": self.client_id,
            "scopes": self.scopes,
            "savedAtMs": self.saved_at_ms,
        });
        if let Some(map) = value.as_object_mut() {
            if let Some(email) = &self.email {
                map.insert("email".into(), serde_json::json!(email));
            }
            if let Some(name) = &self.name {
                map.insert("name".into(), serde_json::json!(name));
            }
        }
        value
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRegistration {
    pub id: String,
    pub label: String,
    pub client_id: String,
    pub host_id: String,
    pub saved_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreFile {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<StoredProfile>,
    #[serde(default)]
    pub pending_registrations: Vec<PendingRegistration>,
}

impl StoreFile {
    pub fn empty() -> Self {
        Self {
            version: STORE_VERSION,
            ..Self::default()
        }
    }

    pub fn active(&self) -> Option<&StoredProfile> {
        let id = self.active_profile.as_deref()?;
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile(&self, id: &str) -> Option<&StoredProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut StoredProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn pending(&self, id: &str) -> Option<&PendingRegistration> {
        self.pending_registrations.iter().find(|p| p.id == id)
    }

    pub fn upsert(&mut self, profile: StoredProfile) {
        match self.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(slot) => *slot = profile,
            None => self.profiles.push(profile),
        }
    }

    pub fn next_label(&self, requested: Option<&str>) -> String {
        let used: Vec<&str> = self
            .profiles
            .iter()
            .map(|p| p.label.as_str())
            .chain(self.pending_registrations.iter().map(|p| p.label.as_str()))
            .collect();
        if let Some(raw) = requested {
            let base = raw.trim();
            if !base.is_empty() && !used.contains(&base) {
                return base.to_string();
            }
            if !base.is_empty() {
                let mut n = 2;
                loop {
                    let candidate = format!("{base} ({n})");
                    if !used.contains(&candidate.as_str()) {
                        return candidate;
                    }
                    n += 1;
                }
            }
        }
        let mut n = 1;
        loop {
            let candidate = format!("ChatGPT 账户 {n}");
            if !used.contains(&candidate.as_str()) {
                return candidate;
            }
            n += 1;
        }
    }
}

#[derive(Debug, Clone)]
pub struct CredentialStore {
    path: PathBuf,
}

impl CredentialStore {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE_NAME),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> StoreFile {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return StoreFile::empty();
        };
        match serde_json::from_str::<StoreFile>(&text) {
            Ok(mut file) => {
                file.version = STORE_VERSION;
                file
            }
            Err(e) => {
                log::warn!(
                    "[siwc] 凭据文件解析失败（按空启动，原文件保留）：{} {e}",
                    self.path.display()
                );
                StoreFile::empty()
            }
        }
    }

    pub fn save(&self, file: &StoreFile) -> Result<(), SiwcError> {
        let text = serde_json::to_string_pretty(file)
            .map_err(|e| SiwcError::new(SiwcCode::StoreFailure, format!("凭据序列化失败: {e}")))?;
        write_json_atomic(&self.path, &text)
    }
}

pub(crate) fn write_json_atomic(path: &Path, text: &str) -> Result<(), SiwcError> {
    qaqh_oauth_core::store::atomic_write_json(path, text).map_err(|failure| {
        let message = match failure {
            qaqh_oauth_core::store::StoreFailure::CreateDir { parent, reason } => {
                format!("创建目录失败 {parent}: {reason}")
            }
            qaqh_oauth_core::store::StoreFailure::WriteTemp { temp, reason } => {
                format!("写临时文件失败 {temp}: {reason}")
            }
            qaqh_oauth_core::store::StoreFailure::Rename { path, reason } => {
                format!("落盘失败 {path}: {reason}")
            }
        };
        SiwcError::new(SiwcCode::StoreFailure, message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, label: &str) -> StoredProfile {
        StoredProfile {
            id: id.to_string(),
            label: label.to_string(),
            status: ProfileStatus::Connected,
            client_id: "oaiapp_test".into(),
            host_id: "urn:uuid:0191f0a0-1111-4222-8333-444455556666".into(),
            subject: "sub-1".into(),
            issuer: "https://auth.openai.com".into(),
            email: Some("user@example.com".into()),
            name: Some("User".into()),
            scopes: vec!["openid".into(), crate::protocol::SHARING_SCOPE.into()],
            saved_at_ms: 1,
            credentials: None,
            pending_refresh: false,
        }
    }

    fn token_set() -> TokenSet {
        TokenSet {
            access_token: Some("ACCESS-TOKEN-PLAINTEXT".into()),
            refresh_token: Some("REFRESH-TOKEN-PLAINTEXT".into()),
            id_token: Some("ID-TOKEN-PLAINTEXT".into()),
            expires_at_ms: Some(10_000),
            earliest_refresh_at_ms: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn tokens_are_never_plaintext_on_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = CredentialStore::new(dir.path());
        let mut file = StoreFile::empty();
        let mut entry = profile("p1", "ChatGPT 账户 1");
        entry.set_token_set(&token_set()).expect("protect");
        file.profiles.push(entry);
        file.active_profile = Some("p1".into());
        store.save(&file).expect("save");

        let raw = std::fs::read_to_string(store.path()).expect("read back");
        for banned in [
            "ACCESS-TOKEN-PLAINTEXT",
            "REFRESH-TOKEN-PLAINTEXT",
            "ID-TOKEN-PLAINTEXT",
        ] {
            assert!(!raw.contains(banned), "磁盘出现明文 {banned}: {raw}");
        }
        let reloaded = store.load();
        let set = reloaded
            .profile("p1")
            .expect("profile")
            .token_set()
            .expect("decrypt")
            .expect("some");
        assert_eq!(set, token_set());
    }

    #[test]
    fn sharing_requires_scope_credentials_and_connected_status() {
        let mut entry = profile("p1", "a");
        assert!(!entry.sharing(), "无凭据不算 sharing");
        entry.set_token_set(&token_set()).expect("protect");
        assert!(entry.sharing());

        entry.scopes = vec!["openid".into(), "email".into()];
        assert!(
            !entry.sharing(),
            "缺 chatgpt.tokens.use.direct 即未授权套餐"
        );

        entry.scopes.push(crate::protocol::SHARING_SCOPE.into());
        entry.status = ProfileStatus::ReauthRequired;
        assert!(!entry.sharing(), "需重登时不得声称可用");
    }

    #[test]
    fn identity_only_sign_in_is_representable() {

        let mut entry = profile("p1", "a");
        entry.scopes = vec!["openid".into(), "profile".into(), "email".into()];
        entry
            .set_token_set(&TokenSet {
                access_token: None,
                refresh_token: None,
                id_token: Some("id".into()),
                expires_at_ms: None,
                earliest_refresh_at_ms: None,
            })
            .expect("protect");
        assert!(entry.has_credentials());
        assert!(!entry.sharing());
        assert!(!entry.has_sharing_scope());
    }

    #[test]
    fn clear_credentials_keeps_registration() {
        let mut entry = profile("p1", "a");
        entry.set_token_set(&token_set()).expect("protect");
        entry.clear_credentials(ProfileStatus::ReauthRequired);
        assert!(!entry.has_credentials());
        assert!(entry.token_set().expect("read").is_none());
        assert_eq!(
            entry.client_id, "oaiapp_test",
            "注册必须保留以复用 client_id"
        );
        assert_eq!(entry.subject, "sub-1");
        assert!(!entry.sharing());
    }

    #[test]
    fn corrupt_file_starts_empty_without_deleting_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = CredentialStore::new(dir.path());
        std::fs::write(store.path(), "{not json").expect("seed");
        let loaded = store.load();
        assert!(loaded.profiles.is_empty());
        assert!(
            store.path().exists(),
            "损坏文件不得被删除（可能仍可人工恢复）"
        );
    }

    #[test]
    fn labels_are_unique_and_human_readable() {
        let mut file = StoreFile::empty();
        assert_eq!(file.next_label(None), "ChatGPT 账户 1");
        file.profiles.push(profile("p1", "ChatGPT 账户 1"));
        assert_eq!(file.next_label(None), "ChatGPT 账户 2");
        assert_eq!(file.next_label(Some("我的 Plus")), "我的 Plus");
        file.profiles.push(profile("p2", "我的 Plus"));
        assert_eq!(file.next_label(Some("我的 Plus")), "我的 Plus (2)");

        assert_eq!(file.next_label(Some("   ")), "ChatGPT 账户 2");
    }

    #[test]
    fn public_projection_has_no_token_fields() {
        let mut entry = profile("p1", "a");
        entry.set_token_set(&token_set()).expect("protect");
        let projected = entry.to_public_json().to_string();
        for banned in ["access_token", "refresh_token", "id_token", "credentials"] {
            assert!(
                !projected.contains(banned),
                "投影泄漏 {banned}: {projected}"
            );
        }
        assert!(projected.contains("\"sharing\":true"));
    }
}
