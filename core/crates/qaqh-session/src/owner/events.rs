
use std::sync::Arc;

use std::time::{SystemTime, UNIX_EPOCH};

use qaqh_protocol::{SessionEvent, SessionEventFrame};

use crate::replay_ring::{AttachResult, ReplayRing, ReplaySlice};

fn server_ts_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

pub(crate) fn emit(
    events: &tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
    replay: &ReplayRing,
    event: SessionEvent,
) {
    replay.emit(events, server_ts_ms(), event);
}

pub(crate) fn attach_after(
    events: &tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
    replay: &ReplayRing,
    after_seq: Option<u64>,
) -> AttachResult {
    replay.attach_after(events, after_seq)
}

pub(crate) fn replay_after(replay: &ReplayRing, after_seq: Option<u64>) -> ReplaySlice {
    replay.slice_after(after_seq)
}
