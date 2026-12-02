
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{GitxError, Result};

#[must_use]
pub fn registry_path(base_dir: &Path) -> PathBuf {
    base_dir.join("registry.json")
}

#[must_use]
pub fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRecord {
    pub id: String,
    pub branch: String,
    pub slug: String,
    pub path: PathBuf,
    pub head_sha: String,
    pub owner_session_id: Option<String>,
    pub created_at_ms: i64,
}

pub struct Registry {
    file_path: PathBuf,
    records: Vec<WorktreeRecord>,
}

impl Registry {

    pub fn load(base_dir: &Path) -> Result<Self> {
        let file_path = registry_path(base_dir);
        let records = match std::fs::read_to_string(&file_path) {
            Ok(content) => serde_json::from_str(&content)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self { file_path, records })
    }

    fn save(&self) -> Result<()> {
        let parent = self
            .file_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut temp, &self.records)?;
        use std::io::Write as _;
        temp.flush()?;
        temp.persist(&self.file_path)
            .map_err(|persist_error| GitxError::Io(persist_error.error))?;
        Ok(())
    }

    #[must_use]
    pub fn records(&self) -> &[WorktreeRecord] {
        &self.records
    }

    #[must_use]
    pub fn find(&self, id: &str) -> Option<&WorktreeRecord> {
        self.records.iter().find(|record| record.id == id)
    }

    pub fn insert(&mut self, record: WorktreeRecord) -> Result<()> {
        self.records.push(record);
        self.save()
    }

    pub fn bind_owner(&mut self, id: &str, session_id: &str) -> Result<WorktreeRecord> {
        let current = self
            .find(id)
            .cloned()
            .ok_or_else(|| GitxError::NotManaged(id.to_string()))?;
        if let Some(existing) = current.owner_session_id.as_deref() {
            if existing == session_id {
                return Ok(current);
            }
            return Err(GitxError::OwnerConflict(id.to_string(), existing.to_string()));
        }
        if let Some(record) = self.records.iter_mut().find(|record| record.id == id) {
            record.owner_session_id = Some(session_id.to_string());
        }
        self.save()?;
        let bound = self
            .find(id)
            .cloned()
            .ok_or_else(|| GitxError::NotManaged(id.to_string()))?;
        Ok(bound)
    }

    pub fn unbind_owner(&mut self, id: &str, session_id: &str) -> Result<()> {
        let current = self
            .find(id)
            .cloned()
            .ok_or_else(|| GitxError::NotManaged(id.to_string()))?;
        match current.owner_session_id.as_deref() {
            None => Ok(()),
            Some(owner) if owner == session_id => {
                if let Some(record) = self.records.iter_mut().find(|record| record.id == id) {
                    record.owner_session_id = None;
                }
                self.save()
            }
            Some(owner) => Err(GitxError::NotOwner(id.to_string(), owner.to_string())),
        }
    }

    pub fn remove(&mut self, id: &str) -> Result<WorktreeRecord> {
        let index = self
            .records
            .iter()
            .position(|record| record.id == id)
            .ok_or_else(|| GitxError::NotManaged(id.to_string()))?;
        let record = self.records.remove(index);
        self.save()?;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample_record(path: &Path) -> WorktreeRecord {
        WorktreeRecord {
            id: "0199wt-0001".to_string(),
            branch: "feature/auth".to_string(),
            slug: "feature-auth-abcd".to_string(),
            path: path.to_path_buf(),
            head_sha: "a".repeat(40),
            owner_session_id: None,
            created_at_ms: 1_760_000_000_000,
        }
    }

    #[test]
    fn load_missing_file_is_empty_registry() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::load(dir.path()).unwrap();
        assert!(registry.records().is_empty());
    }

    #[test]
    fn insert_persists_across_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path()).unwrap();
        registry.insert(sample_record(dir.path())).unwrap();
        let reloaded = Registry::load(dir.path()).unwrap();
        assert_eq!(reloaded.records().len(), 1);
        assert_eq!(reloaded.records()[0].branch, "feature/auth");
    }

    #[test]
    fn bind_owner_is_cas() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path()).unwrap();
        registry.insert(sample_record(dir.path())).unwrap();
        assert!(registry.bind_owner("0199wt-0001", "ses-1").is_ok());
        let conflict = registry.bind_owner("0199wt-0001", "ses-2");
        assert!(matches!(conflict, Err(GitxError::OwnerConflict(_, _))));

        assert!(registry.bind_owner("0199wt-0001", "ses-1").is_ok());

        registry.unbind_owner("0199wt-0001", "ses-1").unwrap();
        assert!(registry.bind_owner("0199wt-0001", "ses-2").is_ok());
    }

    #[test]
    fn unbind_by_non_owner_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path()).unwrap();
        registry.insert(sample_record(dir.path())).unwrap();
        registry.bind_owner("0199wt-0001", "ses-1").unwrap();
        let wrong = registry.unbind_owner("0199wt-0001", "ses-2");
        assert!(matches!(wrong, Err(GitxError::NotOwner(_, _))));
    }

    #[test]
    fn unknown_id_reports_not_managed() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path()).unwrap();
        let missing = registry.bind_owner("nope", "ses-1");
        assert!(matches!(missing, Err(GitxError::NotManaged(_))));
    }
}
