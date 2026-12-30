//! 已封口历史行的轻量缓存:同文档的 Markdown 段拆分只做一次。
//!
//! 底层统一使用 `qaqh_gpui_render::s3fifo::S3FifoCache`：命中零队列写放大、零 tombstone 停顿，
//! 抗一次性扫描污染，字节与条数双封顶。

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use qaqh_gpui_render::s3fifo::S3FifoCache;

use crate::markdown::MarkdownSegment;

/// 拆分缓存字节帽(4 MiB)。
pub const SEALED_SPLIT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 拆分缓存条目帽。
pub const SEALED_SPLIT_CACHE_MAX_ENTRIES: usize = 128;

#[cfg(test)]
pub(crate) static SPLIT_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct SplitCache {
    inner: S3FifoCache<u64, Arc<[MarkdownSegment]>>,
}

impl Default for SplitCache {
    fn default() -> Self {
        Self {
            inner: S3FifoCache::new(SEALED_SPLIT_CACHE_MAX_BYTES, SEALED_SPLIT_CACHE_MAX_ENTRIES),
        }
    }
}

static SPLIT_CACHE: OnceLock<Mutex<SplitCache>> = OnceLock::new();

/// 当前 Markdown 段拆分缓存 `(条目数, 驻留字节数)`；未初始化时返回 `(0, 0)`。
pub fn split_cache_stats() -> (usize, usize) {
    SPLIT_CACHE
        .get()
        .and_then(|lock| lock.try_lock().ok())
        .map(|cache| (cache.inner.len(), cache.inner.resident_bytes()))
        .unwrap_or((0, 0))
}

fn guard() -> MutexGuard<'static, SplitCache> {
    SPLIT_CACHE
        .get_or_init(|| Mutex::new(SplitCache::default()))
        .lock()
        .expect("markdown split cache poisoned")
}

fn segments_bytes(segments: &[MarkdownSegment]) -> usize {
    segments
        .iter()
        .map(|segment| match segment {
            MarkdownSegment::Prose(text) => text.len(),
            MarkdownSegment::Table { markdown, .. } => markdown.len(),
            MarkdownSegment::Surface { surface_id } => surface_id.len(),
        })
        .sum()
}

/// 已封口文档的段拆分:命中直接复用同一 `Arc<[MarkdownSegment]>`,未命中才真正扫一遍。
pub(crate) fn split_cached(source: &str) -> Arc<[MarkdownSegment]> {
    let key = qaqh_gpui_render::highlight::fast_hash64(source);
    let mut cache = guard();
    if let Some(segments) = cache.inner.get(&key).cloned() {
        return segments;
    }
    drop(cache);
    let segments: Arc<[MarkdownSegment]> =
        Arc::from(crate::markdown::split_markdown_tables(source).into_boxed_slice());
    #[cfg(test)]
    SPLIT_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut cache = guard();
    let added = segments_bytes(&segments);
    cache.inner.insert(key, Arc::clone(&segments), added);
    segments
}

#[cfg(test)]
mod tests {
    use super::{SPLIT_RUNS, guard, split_cached};
    use crate::markdown::MarkdownSegment;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// 宪法 #12 反证:热点文档连续命中 10,000 次时,S3-FIFO 队列不得增长（零 tombstone）。
    #[test]
    fn sealed_markdown_split_cache_compacts_lru_order_on_repeated_hits() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let source = "热行文本\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
        for _ in 0..10_000 {
            let _ = split_cached(source);
        }
        let cache = guard();
        assert_eq!(
            cache.inner.queue_len(),
            cache.inner.len(),
            "S3-FIFO 队列不得产生任何 tombstone 膨胀"
        );
    }

    /// 宪法 #12 反证:同一已封口长文档连续查询 10 次,段拆分只执行 1 次。
    #[test]
    fn sealed_markdown_split_cache_runs_once_per_document() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let source = "# 交接概览\n\n正文段落一,含 `inline code` 与 [链接](https://example.com)。\n\n\
| 列 A | 列 B |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nfn main() { let x = 1; }\n```\n\n尾段落。\n";
        SPLIT_RUNS.store(0, Ordering::Relaxed);
        let mut first: Option<Arc<[MarkdownSegment]>> = None;
        for _ in 0..10 {
            let segments = split_cached(source);
            assert!(
                segments
                    .iter()
                    .any(|segment| matches!(segment, MarkdownSegment::Table { .. })),
                "表格段丢失"
            );
            match &first {
                None => first = Some(segments),
                Some(prev) => assert!(Arc::ptr_eq(prev, &segments), "同一文档重复拆分(未命中缓存)"),
            }
        }
        assert_eq!(
            SPLIT_RUNS.load(Ordering::Relaxed),
            1,
            "split_markdown_tables 执行次数应恒为 1"
        );
    }
}
