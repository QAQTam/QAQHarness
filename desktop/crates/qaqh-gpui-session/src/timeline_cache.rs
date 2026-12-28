//! `SessionStore` 时间线投影结构指纹缓存（独立子模块，避免膨胀 `store.rs` / `timeline.rs`）。
//!
//! 动画帧、1s 计时器、悬停、折叠展开与滚动等 UI 刷新不会改变会话事件序列与时间线结构；
//! 命中指纹时直接 O(1) 复用 `Arc<Vec<TimelineItem>>`，彻底消灭每帧 700 块全量投影重建。

use std::sync::Arc;

use qaqh_gpui_wire::delivery::DeliveryState;
use qaqh_protocol::{InputId, TurnId};

use crate::store::SessionStore;
use crate::timeline::{TimelineItem, build_timeline_items};

/// 决定 `build_timeline_items` 输出的完备结构指纹。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimelineProjectionKey {
    seq: u64,
    timeline_epoch: u64,
    entries_len: usize,
    first_ord: Option<u64>,
    last_ord: Option<u64>,
    tools_len: usize,
    turns_len: usize,
    surfaces_len: usize,
    surfaces_rev_sum: u64,
    streaming_len: usize,
    arg_stream_len: usize,
    wanted_blobs_len: usize,
    settings_rev: Option<u64>,
    collapse_work_trace: bool,
    optimistic: Option<(InputId, DeliveryState)>,
}

impl TimelineProjectionKey {
    #[inline]
    pub(crate) fn of(store: &SessionStore, collapse_work_trace: bool) -> Self {
        Self {
            seq: store.seq,
            timeline_epoch: store.timeline_epoch,
            entries_len: store.entries.len(),
            first_ord: store.entries.first().map(|b| b.ord),
            last_ord: store.entries.last().map(|b| b.ord),
            tools_len: store.tools.len(),
            turns_len: store.turns.len(),
            surfaces_len: store.surfaces.len(),
            surfaces_rev_sum: store
                .surfaces
                .iter()
                .fold(0u64, |acc, d| acc.wrapping_add(d.revision)),
            streaming_len: store.streaming.len(),
            arg_stream_len: store.arg_stream.len(),
            wanted_blobs_len: store.wanted_blobs.len(),
            settings_rev: store.settings.as_ref().map(|s| s.settings_revision),
            collapse_work_trace,
            optimistic: crate::optimistic::key_fingerprint(store),
        }
    }
}

/// 缓存的上一次时间线投影快照。
pub(crate) struct TimelineProjectionCache {
    pub(crate) key: TimelineProjectionKey,
    pub(crate) items: Arc<Vec<TimelineItem>>,
    pub(crate) live_tail_attached: bool,
    pub(crate) live_tail_key: String,
    pub(crate) live_tail_turn_id: Option<TurnId>,
}

/// 获取当前帧的时间线投影；返回 `(items, live_tail_attached, live_tail_key, live_tail_turn_id, rebuilt)`。
pub(crate) fn resolve(
    store: &mut SessionStore,
    collapse_work_trace: bool,
) -> (Arc<Vec<TimelineItem>>, bool, String, Option<TurnId>, bool) {
    let key = TimelineProjectionKey::of(store, collapse_work_trace);
    if let Some(cache) = store.timeline_cache.as_ref()
        && cache.key == key
    {
        return (
            Arc::clone(&cache.items),
            cache.live_tail_attached,
            cache.live_tail_key.clone(),
            cache.live_tail_turn_id.clone(),
            false,
        );
    }

    let projection = build_timeline_items(store, collapse_work_trace);
    let items = Arc::new(projection.items);
    let live_tail_attached = projection.live_tail_attached;
    let live_tail_key = projection.live_tail_key;
    let live_tail_turn_id = projection.live_tail_turn_id;

    store.timeline_cache = Some(TimelineProjectionCache {
        key,
        items: Arc::clone(&items),
        live_tail_attached,
        live_tail_key: live_tail_key.clone(),
        live_tail_turn_id: live_tail_turn_id.clone(),
    });
    store.timeline_items = Arc::clone(&items);

    (
        items,
        live_tail_attached,
        live_tail_key,
        live_tail_turn_id,
        true,
    )
}
