//! 统一字节+条数双封顶 **S3-FIFO**（SOSP '23）缓存原语。
//!
//! 替代仓内三份复制的「双 HashMap + stamp VecDeque tombstone 定期 retain」伪 LRU：
//! - **命中零写放大**：`get()` 仅对槽位频次做 1 字节饱和加一（`0..=3`），零队列追加、零 tombstone、零 `retain` 停顿；
//! - **抗扫描污染**：新写入先进 Small（占 10% 预算），单次流式扫描块未获二次命中即被直接淘汰并记入 Ghost（不占值字节），二次回访直接晋升 Main（占 90% 预算）；
//! - **内置高速键哈希**：对已有高质量哈希键免除 SipHash-1-3 二次计算。

use std::collections::{HashMap, VecDeque};
use std::hash::{BuildHasherDefault, Hash, Hasher};

/// 轻量乘法哈希器（用于内存缓存键，免除 SipHash-1-3 二次开销）。
#[derive(Default)]
pub struct FastCacheHasher(u64);

impl Hasher for FastCacheHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(b);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = self.0.wrapping_add(i).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastCacheHasher>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueKind {
    Small,
    Main,
}

struct Entry<V> {
    value: V,
    bytes: usize,
    freq: u8,
    queue: QueueKind,
}

/// 字节与条数双封顶的 S3-FIFO 缓存。
pub struct S3FifoCache<K, V> {
    entries: FastMap<K, Entry<V>>,
    small: VecDeque<K>,
    main: VecDeque<K>,
    ghost_queue: VecDeque<K>,
    ghost_set: FastMap<K, ()>,
    small_bytes: usize,
    total_bytes: usize,
    max_bytes: usize,
    max_entries: usize,
}

impl<K, V> S3FifoCache<K, V>
where
    K: Eq + Hash + Copy,
{
    /// 创建双封顶 S3-FIFO 缓存。
    pub fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            entries: FastMap::default(),
            small: VecDeque::new(),
            main: VecDeque::new(),
            ghost_queue: VecDeque::new(),
            ghost_set: FastMap::default(),
            small_bytes: 0,
            total_bytes: 0,
            max_bytes,
            max_entries: max_entries.max(1),
        }
    }

    /// 命中查询：仅做 1 字节饱和频次递增（`0..=3`），零队列变更、零分配。
    #[inline]
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let entry = self.entries.get_mut(key)?;
        entry.freq = entry.freq.saturating_add(1).min(3);
        Some(&entry.value)
    }

    /// 仅判存在性（不改频次）。
    #[inline]
    pub fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    /// 插入或覆盖条目，并强制执行字节与条数双预算帽。
    pub fn insert(&mut self, key: K, value: V, bytes: usize) {
        if let Some(existing) = self.entries.get_mut(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(existing.bytes) + bytes;
            if existing.queue == QueueKind::Small {
                self.small_bytes = self.small_bytes.saturating_sub(existing.bytes) + bytes;
            }
            existing.value = value;
            existing.bytes = bytes;
            existing.freq = existing.freq.saturating_add(1).min(3);
            self.enforce_budget();
            return;
        }

        let promoted = self.ghost_set.remove(&key).is_some();
        let queue = if promoted {
            QueueKind::Main
        } else {
            QueueKind::Small
        };
        self.entries.insert(
            key,
            Entry {
                value,
                bytes,
                freq: 0,
                queue,
            },
        );
        self.total_bytes += bytes;
        match queue {
            QueueKind::Small => {
                self.small_bytes += bytes;
                self.small.push_back(key);
            }
            QueueKind::Main => {
                self.main.push_back(key);
            }
        }
        self.enforce_budget();
    }

    /// 强制执行字节帽与条数帽（单条超帽的巨条目最终会被自己逐出，帽恒成立）。
    pub fn enforce_budget(&mut self) {
        let small_byte_cap = (self.max_bytes / 10).max(1);
        let small_entry_cap = (self.max_entries / 10).max(1);
        while self.total_bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let prefer_small = self.small_bytes > small_byte_cap
                || self.small.len() > small_entry_cap
                || self.main.is_empty();
            if prefer_small {
                if !self.evict_small() && !self.evict_main() {
                    break;
                }
            } else if !self.evict_main() && !self.evict_small() {
                break;
            }
        }
    }

    fn evict_small(&mut self) -> bool {
        while let Some(key) = self.small.pop_front() {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if entry.queue != QueueKind::Small {
                continue;
            }
            if entry.freq > 0 {
                // 在 Small 期内被二次访问：晋升到 Main，频次清零。
                entry.freq = 0;
                entry.queue = QueueKind::Main;
                self.small_bytes = self.small_bytes.saturating_sub(entry.bytes);
                self.main.push_back(key);
                // 晋升本身未释放字节，继续向后找真正可淘汰项。
                continue;
            }
            if let Some(removed) = self.entries.remove(&key) {
                self.small_bytes = self.small_bytes.saturating_sub(removed.bytes);
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                self.record_ghost(key);
                return true;
            }
        }
        false
    }

    fn evict_main(&mut self) -> bool {
        while let Some(key) = self.main.pop_front() {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if entry.queue != QueueKind::Main {
                continue;
            }
            if entry.freq > 0 {
                entry.freq -= 1;
                self.main.push_back(key);
                continue;
            }
            if let Some(removed) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
                return true;
            }
        }
        false
    }

    fn record_ghost(&mut self, key: K) {
        if self.ghost_set.insert(key, ()).is_none() {
            self.ghost_queue.push_back(key);
        }
        while self.ghost_queue.len() > self.max_entries {
            if let Some(old) = self.ghost_queue.pop_front() {
                self.ghost_set.remove(&old);
            }
        }
    }

    /// 当前驻留字节数。
    #[inline]
    pub fn resident_bytes(&self) -> usize {
        self.total_bytes
    }

    /// 当前驻留条数。
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 当前活跃队列总长度（无 tombstone，恒等于 `len()`）。
    #[inline]
    pub fn queue_len(&self) -> usize {
        self.small.len() + self.main.len()
    }
}

#[cfg(test)]
mod tests {
    use super::S3FifoCache;

    #[test]
    fn s3fifo_zero_tombstone_growth_and_scan_resistance() {
        let mut cache: S3FifoCache<u64, u64> = S3FifoCache::new(1024, 16);
        // 热点项先入场并被命中，应晋升 Main 不被后续扫描冲垮
        cache.insert(1, 100, 64);
        assert_eq!(cache.get(&1), Some(&100));
        cache.insert(2, 200, 64);
        assert_eq!(cache.get(&2), Some(&200));

        // 连续 10,000 次热命中：队列长度恒等于驻留条数（零 tombstone 增长）
        for _ in 0..10_000 {
            assert_eq!(cache.get(&1), Some(&100));
        }
        assert_eq!(cache.queue_len(), cache.len());

        // 模拟一次性流式扫描洪峰（30 个一次性 key）
        for scan in 100..130u64 {
            cache.insert(scan, scan, 64);
        }
        assert!(cache.resident_bytes() <= 1024);
        assert!(cache.len() <= 16);
        assert_eq!(cache.queue_len(), cache.len());
        // 热点项 1 经过扫描洪峰依然幸存
        assert_eq!(cache.get(&1), Some(&100));
    }
}
