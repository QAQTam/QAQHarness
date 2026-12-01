use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use qaqh_protocol::ContentHash;
use sha2::Digest;

use super::artifact::{ArtifactBlobStore, ContentRef2};
use super::failure::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

pub const DEFAULT_ARTIFACT_BUDGET_BYTES: u64 = 256 * 1024 * 1024;

pub struct DiskArtifactBlobStore {
    root: PathBuf,
    budget_bytes: u64,
}

impl DiskArtifactBlobStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            budget_bytes: DEFAULT_ARTIFACT_BUDGET_BYTES,
        }
    }

    pub fn with_budget(root: impl Into<PathBuf>, budget_bytes: u64) -> Self {
        Self {
            root: root.into(),
            budget_bytes,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resident_bytes(&self) -> usize {
        0
    }

    fn path_for(&self, hash: &ContentHash) -> PathBuf {
        let name = hash.to_hex();
        let bucket = name.get(..2).unwrap_or("00").to_owned();
        self.root.join(bucket).join(name)
    }

    fn make_room(&self, incoming: u64) -> Result<(), ToolFailure> {
        if incoming > self.budget_bytes {
            return Err(blob_fault("artifact exceeds the disk blob budget"));
        }
        let mut used: u64 = 0;
        let mut entries = collect_entries(&self.root)?;
        for (len, _, _) in &entries {
            used = used.saturating_add(*len);
        }
        if used.saturating_add(incoming) <= self.budget_bytes {
            return Ok(());
        }
        entries.sort_by(|left, right| left.1.cmp(&right.1));
        for (len, _, path) in entries {
            if used.saturating_add(incoming) <= self.budget_bytes {
                break;
            }
            fs::remove_file(&path).map_err(|error| {
                blob_fault(&format!("evict {}: {error}", path.display()))
            })?;
            used = used.saturating_sub(len);
        }
        Ok(())
    }
}

impl ArtifactBlobStore for DiskArtifactBlobStore {
    fn put(&self, bytes: &[u8], media_type: &str) -> Result<ContentRef2, ToolFailure> {
        let len = bytes.len() as u64;
        let hash = ContentHash::from_bytes(sha2::Sha256::digest(bytes).into());
        let target = self.path_for(&hash);
        if target.exists() {
            return Ok(ContentRef2::Blob { hash, len });
        }
        self.make_room(len)?;
        let bucket = target
            .parent()
            .ok_or_else(|| blob_fault("artifact path has no parent"))?;
        fs::create_dir_all(bucket)
            .map_err(|error| blob_fault(&format!("create {}: {error}", bucket.display())))?;
        let staging = bucket.join(format!(
            ".{}-{}-{}.tmp",
            std::process::id(),
            now_nanos(),
            media_type.len()
        ));
        {
            let mut file = fs::File::create(&staging)
                .map_err(|error| blob_fault(&format!("create {}: {error}", staging.display())))?;
            file.write_all(bytes)
                .map_err(|error| blob_fault(&format!("write {}: {error}", staging.display())))?;
            file.sync_all()
                .map_err(|error| blob_fault(&format!("sync {}: {error}", staging.display())))?;
        }
        fs::rename(&staging, &target).map_err(|error| {
            let _ = fs::remove_file(&staging);
            blob_fault(&format!("publish {}: {error}", target.display()))
        })?;
        Ok(ContentRef2::Blob { hash, len })
    }

    fn get(&self, hash: &ContentHash) -> Result<Vec<u8>, ToolFailure> {
        let path = self.path_for(hash);
        let bytes = fs::read(&path).map_err(|error| {
            ToolFailure::new(
                ErrorStage::Execution,
                ToolErrorCode::resource_missing(),
                ErrorDetail::ResourceMissing {
                    path: format!("artifact:{}: {error}", path.display()),
                },
            )
        })?;
        let observed = ContentHash::from_bytes(sha2::Sha256::digest(&bytes).into());
        if &observed != hash {
            return Err(blob_fault("artifact bytes do not match their content hash"));
        }
        Ok(bytes)
    }
}

fn collect_entries(root: &Path) -> Result<Vec<(u64, SystemTime, PathBuf)>, ToolFailure> {
    let mut entries = Vec::new();
    let buckets = match fs::read_dir(root) {
        Ok(buckets) => buckets,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(entries),
        Err(error) => return Err(blob_fault(&format!("scan {}: {error}", root.display()))),
    };
    for bucket in buckets {
        let bucket =
            bucket.map_err(|error| blob_fault(&format!("scan {}: {error}", root.display())))?;
        let files = match fs::read_dir(bucket.path()) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(blob_fault(&format!(
                    "scan {}: {error}",
                    bucket.path().display()
                )));
            }
        };
        for file in files {
            let file = file
                .map_err(|error| blob_fault(&format!("scan {}: {error}", root.display())))?;
            let metadata = file
                .metadata()
                .map_err(|error| blob_fault(&format!("stat {}: {error}", file.path().display())))?;
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            entries.push((metadata.len(), modified, file.path()));
        }
    }
    Ok(entries)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

fn blob_fault(reason: &str) -> ToolFailure {
    ToolFailure::new(
        ErrorStage::Execution,
        ToolErrorCode::blob_store_fault(),
        ErrorDetail::BlobStoreFault {
            reason: reason.to_owned(),
        },
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn disk_blob_store_keeps_payloads_off_the_heap_and_evicts_to_budget() {
        let dir = tempfile::tempdir().unwrap();
        let store = DiskArtifactBlobStore::with_budget(dir.path(), 4 * 1024 * 1024);
        let payload = vec![7u8; 1024 * 1024];
        let mut kept = Vec::new();
        for index in 0..32 {
            let mut chunk = payload.clone();
            chunk[0] = index as u8;
            let reference = store.put(&chunk, "application/octet-stream").unwrap();
            assert_eq!(store.resident_bytes(), 0);
            kept.push((reference, chunk));
        }
        let total: u64 = collect_entries(dir.path())
            .unwrap()
            .iter()
            .map(|(len, _, _)| *len)
            .sum();
        assert!(
            total <= 4 * 1024 * 1024,
            "disk blob store grew past its budget: {total}"
        );
        for (reference, chunk) in &kept {
            if let ContentRef2::Blob { hash, len } = reference {
                let path = store.path_for(hash);
                if path.exists() {
                    assert_eq!(store.get(hash).unwrap(), *chunk);
                    assert_eq!(*len, chunk.len() as u64);
                }
            }
        }
    }
}