//! 持久化 Git ↔ Forge 授权账本（单一权威 `~/.qaqh/git/grants.json`）。
//! 损坏 JSON 一律 Fail-Closed；`Repo` 作用域优先级高于 `Host`。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_protocol::{GitAuthGrantScope, GitAuthGrantView};
use serde::{Deserialize, Serialize};

use crate::error::{GitxError, Result};

/// 持久化作用域（与桌面端 `git_consent.rs` JSON 形状一致）。
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredGrantScope {
    Repo { host: String, slug: String },
    Host { host: String },
}

impl StoredGrantScope {
    pub fn host(&self) -> &str {
        match self {
            Self::Repo { host, .. } | Self::Host { host } => host,
        }
    }

    pub fn from_wire(scope: &GitAuthGrantScope) -> Self {
        match scope {
            GitAuthGrantScope::Repo { host, slug } => Self::Repo {
                host: host.trim().to_ascii_lowercase(),
                slug: slug.trim().to_owned(),
            },
            GitAuthGrantScope::Host { host } => Self::Host {
                host: host.trim().to_ascii_lowercase(),
            },
        }
    }

    pub fn to_wire(&self) -> GitAuthGrantScope {
        match self {
            Self::Repo { host, slug } => GitAuthGrantScope::Repo {
                host: host.clone(),
                slug: slug.clone(),
            },
            Self::Host { host } => GitAuthGrantScope::Host { host: host.clone() },
        }
    }

    pub fn matches(&self, host: &str, slug: Option<&str>) -> bool {
        let host_eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        match self {
            Self::Host { host: h } => host_eq(h, host),
            Self::Repo { host: h, slug: s } => {
                host_eq(h, host) && slug.is_some_and(|target| s.eq_ignore_ascii_case(target))
            }
        }
    }

    pub fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Host { host: a }, Self::Host { host: b }) => a.eq_ignore_ascii_case(b),
            (
                Self::Repo {
                    host: ah,
                    slug: as_,
                },
                Self::Repo {
                    host: bh,
                    slug: bs,
                },
            ) => ah.eq_ignore_ascii_case(bh) && as_.eq_ignore_ascii_case(bs),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredGrantRecord {
    pub provider: String,
    pub host: String,
    pub scope: StoredGrantScope,
    pub login: Option<String>,
    pub allow: bool,
    pub updated_at_ms: u64,
}

impl StoredGrantRecord {
    pub fn to_wire(&self) -> GitAuthGrantView {
        GitAuthGrantView {
            provider: self.provider.clone(),
            host: self.host.clone(),
            scope: self.scope.to_wire(),
            login: self.login.clone(),
            allow: self.allow,
            updated_at_ms: self.updated_at_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrantLookup {
    Unknown,
    Allowed(StoredGrantScope),
    Denied(StoredGrantScope),
}

pub fn default_grants_path() -> PathBuf {
    let base = std::env::var("QAQH_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".qaqh"))
        })
        .unwrap_or_else(|| PathBuf::from(".qaqh"));
    base.join("git").join("grants.json")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub struct GrantStore {
    path: PathBuf,
}

impl Default for GrantStore {
    fn default() -> Self {
        Self::new(default_grants_path())
    }
}

impl GrantStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<StoredGrantRecord>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read_to_string(&self.path)
            .map_err(|e| GitxError::GrantStore(format!("read {}: {e}", self.path.display())))?;
        let records: Vec<StoredGrantRecord> = serde_json::from_str(&raw).map_err(|e| {
            GitxError::GrantStore(format!(
                "corrupted grant store {} (fail-closed): {e}",
                self.path.display()
            ))
        })?;
        Ok(records)
    }

    fn save(&self, records: &[StoredGrantRecord]) -> Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(|e| {
            GitxError::GrantStore(format!("create dir {}: {e}", parent.display()))
        })?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .map_err(|e| GitxError::GrantStore(format!("create temp file: {e}")))?;
        serde_json::to_writer_pretty(&mut temp, records)
            .map_err(|e| GitxError::GrantStore(format!("serialize grants: {e}")))?;
        use std::io::Write as _;
        temp.flush()
            .map_err(|e| GitxError::GrantStore(format!("flush temp file: {e}")))?;
        temp.as_file()
            .sync_all()
            .map_err(|e| GitxError::GrantStore(format!("fsync temp file: {e}")))?;
        temp.persist(&self.path)
            .map_err(|e| GitxError::GrantStore(format!("persist {}: {}", self.path.display(), e.error)))?;
        Ok(())
    }

    pub fn lookup(&self, host: &str, repo_slug: Option<&str>) -> Result<GrantLookup> {
        let records = self.load()?;
        if let Some(slug) = repo_slug
            && let Some(rec) = records.iter().find(|r| {
                matches!(&r.scope, StoredGrantScope::Repo { .. }) && r.scope.matches(host, Some(slug))
            })
        {
            return Ok(if rec.allow {
                GrantLookup::Allowed(rec.scope.clone())
            } else {
                GrantLookup::Denied(rec.scope.clone())
            });
        }
        if let Some(rec) = records
            .iter()
            .find(|r| matches!(&r.scope, StoredGrantScope::Host { .. }) && r.scope.matches(host, None))
        {
            return Ok(if rec.allow {
                GrantLookup::Allowed(rec.scope.clone())
            } else {
                GrantLookup::Denied(rec.scope.clone())
            });
        }
        Ok(GrantLookup::Unknown)
    }

    pub fn set(
        &self,
        scope: StoredGrantScope,
        provider: String,
        login: Option<String>,
        allow: bool,
    ) -> Result<StoredGrantRecord> {
        let host = scope.host().trim().to_ascii_lowercase();
        if host.is_empty() {
            return Err(GitxError::GrantStore("grant host must not be empty".into()));
        }
        let mut records = self.load()?;
        records.retain(|r| !r.scope.same_target(&scope));
        let record = StoredGrantRecord {
            provider,
            host,
            scope,
            login,
            allow,
            updated_at_ms: now_ms(),
        };
        records.push(record.clone());
        self.save(&records)?;
        Ok(record)
    }

    pub fn revoke(&self, scope: &StoredGrantScope) -> Result<bool> {
        let mut records = self.load()?;
        let before = records.len();
        records.retain(|r| !r.scope.same_target(scope));
        let removed = records.len() != before;
        if removed {
            self.save(&records)?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn corrupted_grant_store_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grants.json");
        std::fs::write(&path, "{not-valid-json").unwrap();
        let store = GrantStore::new(path);
        assert!(matches!(store.load(), Err(GitxError::GrantStore(_))));
        assert!(matches!(
            store.lookup("github.com", Some("owner/repo")),
            Err(GitxError::GrantStore(_))
        ));
    }

    #[test]
    fn repo_scope_precedes_host_scope_and_revoke_persists() {
        let dir = tempfile::tempdir().unwrap();
        let store = GrantStore::new(dir.path().join("grants.json"));
        assert_eq!(
            store.lookup("github.com", Some("owner/repo")).unwrap(),
            GrantLookup::Unknown
        );

        let host_scope = StoredGrantScope::Host {
            host: "github.com".into(),
        };
        let repo_scope = StoredGrantScope::Repo {
            host: "github.com".into(),
            slug: "owner/repo".into(),
        };
        store
            .set(host_scope.clone(), "GitHub".into(), Some("octocat".into()), true)
            .unwrap();
        store
            .set(repo_scope.clone(), "GitHub".into(), Some("octocat".into()), false)
            .unwrap();

        assert_eq!(
            store.lookup("github.com", Some("owner/repo")).unwrap(),
            GrantLookup::Denied(repo_scope.clone())
        );
        assert_eq!(
            store.lookup("github.com", Some("owner/other")).unwrap(),
            GrantLookup::Allowed(host_scope.clone())
        );

        assert!(store.revoke(&repo_scope).unwrap());
        assert!(!store.revoke(&repo_scope).unwrap());
        assert_eq!(
            store.lookup("github.com", Some("owner/repo")).unwrap(),
            GrantLookup::Allowed(host_scope)
        );
    }
}
