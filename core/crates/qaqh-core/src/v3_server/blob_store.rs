
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use qaqh_protocol::ContentHash;

use super::lock;

const MAX_BLOB_STORE_BYTES: usize = 16 * 1024 * 1024;

struct StoreInner {
    entries: BTreeMap<ContentHash, Arc<Vec<u8>>>,
    order: VecDeque<ContentHash>,
    total_bytes: usize,
}

pub(crate) struct BlobStore {
    inner: Mutex<StoreInner>,
}

impl BlobStore {

    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(StoreInner {
                entries: BTreeMap::new(),
                order: VecDeque::new(),
                total_bytes: 0,
            }),
        }
    }

    pub(crate) fn put(&self, bytes: Vec<u8>) -> ContentHash {
        let digest: [u8; 32] = qaqh_config_schema::sha256_bytes(&bytes);
        let hash = ContentHash::from_bytes(digest);
        let len = bytes.len();
        let mut inner = lock(&self.inner);
        if inner.entries.contains_key(&hash) {
            return hash;
        }
        while inner.total_bytes.saturating_add(len) > MAX_BLOB_STORE_BYTES {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(removed) = inner.entries.remove(&oldest) {
                inner.total_bytes = inner.total_bytes.saturating_sub(removed.len());
            }
        }
        inner.total_bytes = inner.total_bytes.saturating_add(len);
        inner.entries.insert(hash, Arc::new(bytes));
        inner.order.push_back(hash);
        hash
    }

    pub(crate) fn get(&self, hash: &ContentHash) -> Option<Arc<Vec<u8>>> {
        lock(&self.inner).entries.get(hash).cloned()
    }

    pub(crate) fn stats(&self) -> (usize, usize) {
        let inner = lock(&self.inner);
        (inner.entries.len(), inner.total_bytes)
    }
}
