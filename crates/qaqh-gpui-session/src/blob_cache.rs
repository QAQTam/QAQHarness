//! 全局单份内容寻址 blob 缓存(图片字节与文本全文同源,按 sha256 去重)。
//!
//! 每个 `SessionStore` 只持句柄(`Arc` 克隆不复制字节),字节与条数双封顶 LRU:
//! 命中更新访问序,超字节或超条数时逐出最旧项。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use qaqh_protocol::ContentHash;

/// 全局缓存字节帽(16 MiB):任何时刻驻留字节恒不超此值。
pub const MAX_BLOB_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// 全局缓存条数帽。
pub const MAX_BLOB_CACHE_ENTRIES: usize = 128;

#[derive(Default)]
struct Inner {
    entries: HashMap<ContentHash, Arc<[u8]>>,
    /// 访问序:每次命中/写入压入 `(hash, stamp)`,淘汰时跳过过期 stamp。
    order: VecDeque<(ContentHash, u64)>,
    stamp: HashMap<ContentHash, u64>,
    seq: u64,
    bytes: usize,
    /// 已登记待取(`FetchBlob` 已发、尚未到货)的哈希。
    pending: HashSet<ContentHash>,
}

impl Inner {
    fn touch(&mut self, hash: ContentHash) {
        self.seq += 1;
        self.stamp.insert(hash, self.seq);
        self.order.push_back((hash, self.seq));
        self.compact_order_if_needed();
    }

    /// 热点重复命中不触发淘汰时,定期清掉过期 stamp,防 `order` 随渲染帧无界增长。
    fn compact_order_if_needed(&mut self) {
        let cap = self.entries.len().saturating_mul(4) + 64;
        if self.order.len() <= cap {
            return;
        }
        let stamp = &self.stamp;
        self.order
            .retain(|(hash, seq)| stamp.get(hash).copied() == Some(*seq));
        if self.order.capacity() > cap * 2 {
            self.order.shrink_to(cap);
        }
    }

    /// 逐出最旧一项;队列耗尽返回 `false`。
    fn evict_oldest(&mut self) -> bool {
        while let Some((hash, stamp)) = self.order.pop_front() {
            if self.stamp.get(&hash).copied() != Some(stamp) {
                continue;
            }
            self.stamp.remove(&hash);
            if let Some(bytes) = self.entries.remove(&hash) {
                self.bytes = self.bytes.saturating_sub(bytes.len());
                return true;
            }
        }
        false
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
        let mut inner = self.inner();
        let bytes = inner.entries.get(hash).cloned()?;
        inner.touch(*hash);
        Some(bytes)
    }

    pub fn put(&self, hash: ContentHash, bytes: Vec<u8>) {
        let mut inner = self.inner();
        inner.pending.remove(&hash);
        if inner.entries.contains_key(&hash) {
            inner.touch(hash);
            return;
        }
        let bytes: Arc<[u8]> = Arc::from(bytes.into_boxed_slice());
        inner.bytes += bytes.len();
        inner.entries.insert(hash, bytes);
        inner.touch(hash);
        while inner.entries.len() > MAX_BLOB_CACHE_ENTRIES || inner.bytes > MAX_BLOB_CACHE_BYTES {
            if !inner.evict_oldest() {
                break;
            }
        }
    }

    /// 首次见到该哈希时登记并返回 `true`(调用方据此发一次 `FetchBlob`)。
    pub fn want(&self, hash: &ContentHash) -> bool {
        let mut inner = self.inner();
        !inner.entries.contains_key(hash) && inner.pending.insert(*hash)
    }

    /// 当前驻留字节数(测试/诊断口径)。
    pub fn resident_bytes(&self) -> usize {
        self.inner().bytes
    }

    /// 当前驻留条数(测试/诊断口径)。
    pub fn len(&self) -> usize {
        self.inner().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[cfg(test)]
    pub fn order_len(&self) -> usize {
        self.inner().order.len()
    }
}
