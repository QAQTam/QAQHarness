
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    View,
    Interact,
    Admin,
}

impl Scope {
    pub fn at_least(self, min: Scope) -> bool {
        self >= min
    }

    fn as_db_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Interact => "interact",
            Self::Admin => "admin",
        }
    }

    fn from_db_str(raw: &str) -> Result<Self, String> {
        match raw {
            "view" => Ok(Self::View),
            "interact" => Ok(Self::Interact),
            "admin" => Ok(Self::Admin),
            other => Err(format!("corrupt device scope {other:?}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {

    pub device_id: String,

    pub name: String,

    pub platform: String,

    pub scope: Scope,

    pub token_digest: String,
    pub created_at_ms: u64,

    pub last_seen_ms: u64,
}

const TOUCH_MIN_DELTA_MS: i64 = 60_000;

pub struct DeviceRegistry {
    db: Arc<qaqh_session::db::Db>,
}

impl std::fmt::Debug for DeviceRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceRegistry").finish_non_exhaustive()
    }
}

fn to_record(row: qaqh_session::db::devices::DeviceRow) -> Result<DeviceRecord, String> {
    Ok(DeviceRecord {
        device_id: row.device_id,
        name: row.name,
        platform: row.platform,
        scope: Scope::from_db_str(&row.scope)?,
        token_digest: row.token_digest,
        created_at_ms: row.created_at_ms.max(0) as u64,
        last_seen_ms: row.last_seen_ms.max(0) as u64,
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn new_ulid() -> String {
    ulid::Ulid::generate().to_string()
}

fn new_device_id() -> String {
    new_ulid()
}

fn new_device_token() -> String {
    format!("{}{}", new_ulid(), new_ulid())
}

pub fn token_digest(token: &str) -> String {
    qaqh_types::sha256_hex(token.as_bytes())
}

impl DeviceRegistry {
    pub fn new(db: Arc<qaqh_session::db::Db>) -> Self {
        Self { db }
    }

    pub async fn issue(
        &self,
        name: &str,
        platform: &str,
        scope: Scope,
    ) -> Result<(String, String), String> {
        let device_id = new_device_id();
        let token = new_device_token();
        let now = now_ms();
        let row = qaqh_session::db::devices::DeviceRow {
            device_id: device_id.clone(),
            name: name.to_string(),
            platform: platform.to_string(),
            scope: scope.as_db_str().to_string(),
            token_digest: token_digest(&token),
            created_at_ms: now as i64,
            last_seen_ms: now as i64,
        };
        self.db
            .write(move |conn| qaqh_session::db::devices::insert(conn, &row))
            .await
            .map_err(|error| format!("device issue persist: {error}"))?;
        Ok((device_id, token))
    }

    pub async fn lookup_by_digest(&self, digest: &str) -> Result<Option<DeviceRecord>, String> {
        let digest = digest.to_string();
        let row = self
            .db
            .read(move |conn| qaqh_session::db::devices::get_by_digest(conn, &digest))
            .await
            .map_err(|error| format!("device lookup: {error}"))?;
        row.map(to_record).transpose()
    }

    pub async fn get(&self, device_id: &str) -> Result<Option<DeviceRecord>, String> {
        let device_id = device_id.to_string();
        let row = self
            .db
            .read(move |conn| qaqh_session::db::devices::get_by_id(conn, &device_id))
            .await
            .map_err(|error| format!("device get: {error}"))?;
        row.map(to_record).transpose()
    }

    pub async fn revoke(&self, device_id: &str) -> Result<Option<String>, String> {
        let device_id = device_id.to_string();
        let removed = self
            .db
            .write(move |conn| qaqh_session::db::devices::delete(conn, &device_id))
            .await
            .map_err(|error| format!("device revoke: {error}"))?;
        Ok(removed.map(|row| row.device_id))
    }

    pub async fn touch(&self, device_id: &str) {
        let device_id = device_id.to_string();
        let result = self
            .db
            .write(move |conn| {
                qaqh_session::db::devices::touch(conn, &device_id, now_ms() as i64, TOUCH_MIN_DELTA_MS)
            })
            .await;
        if let Err(error) = result {

            log::warn!("[ringing] device touch failed: {error}");
        }
    }

    pub async fn list(&self) -> Result<Vec<DeviceRecord>, String> {
        let rows = self
            .db
            .read(|conn| qaqh_session::db::devices::list(conn))
            .await
            .map_err(|error| format!("device list: {error}"))?;
        rows.into_iter().map(to_record).collect()
    }

    pub async fn len(&self) -> Result<usize, String> {
        Ok(self.list().await?.len())
    }

    pub async fn is_empty(&self) -> Result<bool, String> {
        Ok(self.len().await? == 0)
    }
}
