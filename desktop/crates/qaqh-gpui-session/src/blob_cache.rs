//! 全局单份内容寻址 blob 缓存(图片字节与文本全文同源,按 sha256 去重)。
//!
//! 底层统一使用 `qaqh_gpui_render::s3fifo::S3FifoCache`：命中零队列写放大、零 tombstone 停顿，
//! 每个 `SessionStore` 只持句柄(`Arc` 克隆不复制字节),字节与条数双封顶。

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

use qaqh_gpui_render::s3fifo::S3FifoCache;
use qaqh_protocol::ContentHash;

/// 全局缓存字节帽(16 MiB):任何时刻驻留字节恒不超此值。
pub const MAX_BLOB_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// 全局缓存条数帽。
pub const MAX_BLOB_CACHE_ENTRIES: usize = 128;

struct Inner {
    cache: S3FifoCache<ContentHash, Arc<[u8]>>,
    /// 已登记待取(`FetchBlob` 已发、尚未到货)的哈希。
    pending: HashSet<ContentHash>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            cache: S3FifoCache::new(MAX_BLOB_CACHE_BYTES, MAX_BLOB_CACHE_ENTRIES),
            pending: HashSet::new(),
        }
    }
}

/// 全局单份 blob 缓存句柄:`clone` 只增引用计数,不复制字节。
#[derive(Clone, Default)]
pub struct SharedBlobCache(Arc<Mutex<Inner>>);

impl SharedBlobCache {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().expect("blob cache poisoned")
    }

    pub fn get(&self, hash: &ContentHash) -> Option<Arc<[u8]>> {
        self.inner().cache.get(hash).cloned()
    }

    pub fn put(&self, hash: ContentHash, bytes: Vec<u8>) {
        self.put_arc(hash, Arc::from(bytes.into_boxed_slice()));
    }

    pub fn put_arc(&self, hash: ContentHash, bytes: Arc<[u8]>) {
        let mut inner = self.inner();
        inner.pending.remove(&hash);
        if inner.cache.get(&hash).is_some() {
            return;
        }
        let len = bytes.len();
        inner.cache.insert(hash, bytes, len);
    }

    /// 首次见到该哈希时登记并返回 `true`(调用方据此发一次 `FetchBlob`)。
    pub fn want(&self, hash: &ContentHash) -> bool {
        let mut inner = self.inner();
        !inner.cache.contains_key(&hash) && inner.pending.insert(*hash)
    }

    /// 当前驻留字节数(测试/诊断口径)。
    pub fn resident_bytes(&self) -> usize {
        self.inner().cache.resident_bytes()
    }

    /// 当前驻留条数(测试/诊断口径)。
    pub fn len(&self) -> usize {
        self.inner().cache.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[cfg(test)]
    pub fn order_len(&self) -> usize {
        self.inner().cache.queue_len()
    }
}
