
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_ringing_v3::{FrameMeta, SessionEvent, SessionEventFrame};

use crate::replay_ring::{AttachResult, ReplayRing, ReplaySlice};

fn server_ts_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

pub(crate) fn emit(
    events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
    next_seq: &AtomicU64,
    replay: &ReplayRing,
    event: SessionEvent,
) {

    let delivery = event.delivery();
    let frame = SessionEventFrame {
        meta: FrameMeta {
            seq: next_seq.fetch_add(1, Ordering::Relaxed),
            server_ts_ms: server_ts_ms(),
            delivery,
        },
        event,
    };

    replay.push(frame.clone());
    let _ = events.send(frame);
}

pub(crate) fn attach_after(
    events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
    replay: &ReplayRing,
    after_seq: Option<u64>,
) -> AttachResult {
    let receiver = events.subscribe();
    let replay = replay.slice_after(after_seq);
    AttachResult { replay, receiver }
}

pub(crate) fn replay_after(replay: &ReplayRing, after_seq: Option<u64>) -> ReplaySlice {
    replay.slice_after(after_seq)
}
