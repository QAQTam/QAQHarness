//! 已封口历史行的轻量缓存:同文档的 Markdown 段拆分只做一次。
//!
//! 流式吐字时只有尾行变化,历史块每帧都会重新 `split_markdown_tables`
//! (逐行扫围栏/表格)。这里按内容哈希缓存拆分结果,字节与条数双封顶 LRU。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::markdown::MarkdownSegment;

/// 拆分缓存字节帽(4 MiB)。
pub(crate) const SEALED_SPLIT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 拆分缓存条目帽。
pub(crate) const SEALED_SPLIT_CACHE_MAX_ENTRIES: usize = 128;

#[cfg(test)]
pub(crate) static SPLIT_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct SplitCache {
    entries: HashMap<u64, Arc<Vec<MarkdownSegment>>>,
    order: VecDeque<(u64, u64)>,
    stamp: HashMap<u64, u64>,
    seq: u64,
    bytes: usize,
}

static SPLIT_CACHE: OnceLock<Mutex<SplitCache>> = OnceLock::new();

fn guard() -> MutexGuard<'static, SplitCache> {
    SPLIT_CACHE
        .get_or_init(|| Mutex::new(SplitCache::default()))
        .lock()
        .expect("markdown split cache poisoned")
}

fn touch(cache: &mut SplitCache, key: u64) {
    cache.seq += 1;
    cache.stamp.insert(key, cache.seq);
    cache.order.push_back((key, cache.seq));
    let cap = cache.entries.len().saturating_mul(4) + 64;
    if cache.order.len() > cap {
        let stamp = &cache.stamp;
        cache
            .order
            .retain(|(k, seq)| stamp.get(k).copied() == Some(*seq));
        if cache.order.capacity() > cap * 2 {
            cache.order.shrink_to(cap);
        }
    }
}

fn evict(cache: &mut SplitCache) {
    while cache.bytes > SEALED_SPLIT_CACHE_MAX_BYTES
        || cache.entries.len() > SEALED_SPLIT_CACHE_MAX_ENTRIES
    {
        let Some((key, stamp)) = cache.order.pop_front() else {
            break;
        };
        if cache.stamp.get(&key).copied() != Some(stamp) {
            continue;
        }
        cache.stamp.remove(&key);
        if let Some(segments) = cache.entries.remove(&key) {
            cache.bytes = cache.bytes.saturating_sub(segments_bytes(&segments));
        }
    }
}

fn segments_bytes(segments: &[MarkdownSegment]) -> usize {
    segments
        .iter()
        .map(|segment| match segment {
            MarkdownSegment::Prose(text) => text.len(),
            MarkdownSegment::Table { markdown, .. } => markdown.len(),
        })
        .sum()
}

/// 已封口文档的段拆分:命中直接复用同一 `Arc`,未命中才真正扫一遍。
pub(crate) fn split_cached(source: &str) -> Arc<Vec<MarkdownSegment>> {
    let key = qaqh_gpui_render::highlight::fnv1a(source);
    let mut cache = guard();
    if let Some(segments) = cache.entries.get(&key).cloned() {
        touch(&mut cache, key);
        return segments;
    }
    drop(cache);
    let segments = Arc::new(crate::markdown::split_markdown_tables(source));
    #[cfg(test)]
    SPLIT_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut cache = guard();
    let added = segments_bytes(&segments);
    if let Some(old) = cache.entries.insert(key, segments.clone()) {
        cache.bytes = cache.bytes.saturating_sub(segments_bytes(&old));
    }
    cache.bytes += added;
    touch(&mut cache, key);
    evict(&mut cache);
    segments
}

#[cfg(test)]
mod tests {
    use super::{SPLIT_RUNS, guard, split_cached};
    use crate::markdown::MarkdownSegment;
    use std::sync::atomic::Ordering;

    /// 宪法 #12 反证:热点文档连续命中 10,000 次时,LRU `order` 队列不得无界增长。
    #[test]
    fn sealed_markdown_split_cache_compacts_lru_order_on_repeated_hits() {
        let source = "热行文本\n\n| A | B |\n| - | - |\n| 1 | 2 |\n";
        for _ in 0..10_000 {
            let _ = split_cached(source);
        }
        let cache = guard();
        let cap = cache.entries.len().saturating_mul(4) + 64;
        assert!(
            cache.order.len() <= cap,
            "sealed_row LRU order 随命中无界增长:len={} > cap={}",
            cache.order.len(),
            cap
        );
    }

    /// 宪法 #12 反证:同一已封口长文档连续查询 10 次,段拆分只执行 1 次。
    #[test]
    fn sealed_markdown_split_cache_runs_once_per_document() {
        let source = "# 交接概览\n\n正文段落一,含 `inline code` 与 [链接](https://example.com)。\n\n\
| 列 A | 列 B |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nfn main() { let x = 1; }\n```\n\n尾段落。\n";
        SPLIT_RUNS.store(0, Ordering::Relaxed);
        let mut first: Option<std::sync::Arc<Vec<MarkdownSegment>>> = None;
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
                Some(prev) => assert!(
                    std::sync::Arc::ptr_eq(prev, &segments),
                    "同一文档重复拆分(未命中缓存)"
                ),
            }
        }
        assert_eq!(
            SPLIT_RUNS.load(Ordering::Relaxed),
            1,
            "split_markdown_tables 执行次数应恒为 1"
        );
    }
}
