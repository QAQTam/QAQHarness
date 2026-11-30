
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const TRUST_STORE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkspaceTrustRecord {
    pub trusted: bool,

    pub hook_digest: String,

    pub decided_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrustStoreFile {
    version: u32,
    workspaces: BTreeMap<String, WorkspaceTrustRecord>,
}

impl TrustStoreFile {
    fn empty() -> Self {
        Self {
            version: TRUST_STORE_VERSION,
            workspaces: BTreeMap::new(),
        }
    }
}

pub struct HookTrustStore {
    path: PathBuf,
    state: TrustStoreFile,

    corrupt: bool,
}

impl HookTrustStore {

    pub fn load(path: PathBuf) -> Self {
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<TrustStoreFile>(&text) {
                Ok(parsed) if parsed.version == TRUST_STORE_VERSION => parsed,
                Ok(parsed) => {
                    log::error!(
                        "[hooks] trust store {} version {} unsupported; project hooks fail-closed",
                        path.display(),
                        parsed.version
                    );
                    return Self {
                        path,
                        state: TrustStoreFile::empty(),
                        corrupt: true,
                    };
                }
                Err(error) => {
                    log::error!(
                        "[hooks] trust store {} corrupt: {error}; project hooks fail-closed",
                        path.display()
                    );
                    return Self {
                        path,
                        state: TrustStoreFile::empty(),
                        corrupt: true,
                    };
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => TrustStoreFile::empty(),
            Err(error) => {
                log::error!(
                    "[hooks] trust store {} unreadable: {error}; project hooks fail-closed",
                    path.display()
                );
                return Self {
                    path,
                    state: TrustStoreFile::empty(),
                    corrupt: true,
                };
            }
        };
        Self {
            path,
            state,
            corrupt: false,
        }
    }

    pub fn record(&self, workspace_root: &Path) -> Option<&WorkspaceTrustRecord> {
        self.state.workspaces.get(&normalize_root(workspace_root))
    }

    pub fn set_trust(
        &mut self,
        workspace_root: &Path,
        trusted: bool,
        hook_digest: &str,
        decided_at: &str,
    ) -> Result<(), TrustStoreError> {
        if self.corrupt {
            return Err(TrustStoreError::CorruptStore);
        }
        self.state.workspaces.insert(
            normalize_root(workspace_root),
            WorkspaceTrustRecord {
                trusted,
                hook_digest: hook_digest.to_string(),
                decided_at: decided_at.to_string(),
            },
        );
        self.persist()
    }

    fn persist(&self) -> Result<(), TrustStoreError> {
        let text = serde_json::to_string_pretty(&self.state)
            .map_err(|error| TrustStoreError::Io(std::io::Error::other(error)))?;

        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent).map_err(TrustStoreError::Io)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(TrustStoreError::Io)?;
        std::io::Write::write_all(&mut temp, text.as_bytes()).map_err(TrustStoreError::Io)?;
        std::io::Write::flush(&mut temp).map_err(TrustStoreError::Io)?;
        temp.as_file().sync_all().map_err(TrustStoreError::Io)?;
        temp.persist(self.path.clone())
            .map(|_| ())
            .map_err(|error| TrustStoreError::Io(error.error))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn corrupt(&self) -> bool {
        self.corrupt
    }
}

#[derive(Debug)]
pub enum TrustStoreError {
    CorruptStore,
    Io(std::io::Error),
}

impl std::fmt::Display for TrustStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CorruptStore => write!(f, "trust store corrupt; refusing writes"),
            Self::Io(error) => write!(f, "trust store io: {error}"),
        }
    }
}

pub fn normalize_root(root: &Path) -> String {
    let text = root.to_string_lossy().replace('\\', "/");
    if let Some((drive, rest)) = text.split_once(':') {
        format!("{}:{}", drive.to_ascii_lowercase(), rest)
    } else {
        text
    }
}

pub fn project_hooks_digest(lines: &[String]) -> String {
    let mut hasher = Sha256::new();
    let mut sorted = lines.to_vec();
    sorted.sort();
    for line in &sorted {
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();

    hex::encode(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_roundtrip_and_digest_change_requires_retrust() {
        let dir = std::env::temp_dir().join(format!(
            "qaqh-hooks-trust-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("security/workspace-hook-trust-v1.json");
        let root = Path::new("D:/work/demo");

        let digest_a = project_hooks_digest(&["PreToolUse|Bash|bin/a.sh".to_string()]);
        let digest_b = project_hooks_digest(&["PreToolUse|Bash|bin/b.sh".to_string()]);

        {
            let mut store = HookTrustStore::load(path.clone());
            store.set_trust(root, true, &digest_a, "2026-11-22T00:00:00Z").unwrap();
        }
        {
            let store = HookTrustStore::load(path.clone());
            let record = store.record(root).unwrap();
            assert!(record.trusted);
            assert_eq!(record.hook_digest, digest_a);
        }

        {
            let store = HookTrustStore::load(path);
            let record = store.record(root).unwrap();
            assert!(record.trusted);
            assert_ne!(record.hook_digest, digest_b);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_is_fail_closed() {
        let dir = std::env::temp_dir().join(format!(
            "qaqh-hooks-trust-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("security/workspace-hook-trust-v1.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{not json").unwrap();

        let mut store = HookTrustStore::load(path);
        assert!(store.corrupt());
        let result = store.set_trust(
            Path::new("D:/work/demo"),
            true,
            "deadbeef",
            "2026-11-22T00:00:00Z",
        );
        assert!(matches!(result, Err(TrustStoreError::CorruptStore)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
