//! seq + 广播唯一出口(owner 域):「先入环、后广播」的定序纪律落点。
//! V3 帧头(`FrameMeta`)由本模块单点组装:seq 单调、服务端时间权威、
//! 投递分级由事件语义决定(`SessionEvent::delivery`),调用方不得自行挑选。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_ringing_v3::{FrameMeta, SessionEvent, SessionEventFrame};

use crate::replay_ring::{AttachResult, ReplayRing, ReplaySlice};

/// 服务端时钟(毫秒 Unix;唯一时间权威,与 SSE/HTTP 面同一口径)。
fn server_ts_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// 序号 + 广播:单流事件出口的唯一写入点;只允许 owner 泵任务调用。
pub(crate) fn emit(
    events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
    next_seq: &AtomicU64,
    replay: &ReplayRing,
    event: SessionEvent,
) {
    // 无订阅者 = 无连接;持久化数据不回滚,客户端经快照重同步。
    let delivery = event.delivery();
    let frame = SessionEventFrame {
        meta: FrameMeta {
            seq: next_seq.fetch_add(1, Ordering::Relaxed),
            server_ts_ms: server_ts_ms(),
            delivery,
        },
        event,
    };
    // 定序纪律(H1'):**先入环、后广播**。与 `attach_after` 的「先 grab receiver、
    // 后读环」交错时,任一帧至少落在 replay 或 receiver 一处;两处重合同一帧时
    // 由转发侧水位去重。
    replay.push(frame.clone());
    let _ = events.send(frame);
}

/// 读面原子 attach(H1',P0-2026-11-10 报告 §6):**先 grab receiver,再切
/// 回放尾**。`gap=true` 时游标已跌出尾覆盖范围,调用方走快照 resync;
/// 否则 `replay.frames` 补发后由 receiver 无缝续 live。
pub(crate) fn attach_after(
    events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
    replay: &ReplayRing,
    after_seq: Option<u64>,
) -> AttachResult {
    let receiver = events.subscribe();
    let replay = replay.slice_after(after_seq);
    AttachResult { replay, receiver }
}

/// Lagged 后的追赶补发:同 `attach_after` 的环切片,但不新建 receiver。
pub(crate) fn replay_after(replay: &ReplayRing, after_seq: Option<u64>) -> ReplaySlice {
    replay.slice_after(after_seq)
}
