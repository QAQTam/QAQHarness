
use std::collections::VecDeque;
use std::sync::Mutex;

use qaqh_ringing_v3::{SessionEvent, SessionEventFrame};

use crate::owner::EVENT_CHANNEL_CAPACITY;

const REPLAY_FRAME_CAP: usize = 2 * EVENT_CHANNEL_CAPACITY;
const REPLAY_BYTE_CAP: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub struct ReplayRing {
    state: Mutex<RingState>,
}

#[derive(Default)]
struct RingState {
    frames: VecDeque<SessionEventFrame>,
    bytes: usize,
    last_seq: u64,
}

fn frame_footprint(frame: &SessionEventFrame) -> usize {
    std::mem::size_of::<SessionEventFrame>() + event_heap_bytes(&frame.event)
}

fn event_heap_bytes(event: &SessionEvent) -> usize {
    match event {
        SessionEvent::ToolOutputDelta { text, .. }
        | SessionEvent::ToolArgumentsDelta { delta: text, .. }
        | SessionEvent::AnswerDelta { text, .. }
        | SessionEvent::ReasoningDelta { text, .. }
        | SessionEvent::ExecOutputDelta { text, .. } => text.len(),
        SessionEvent::ToolCallUpdated { call, .. } => serde_json::to_string(call)
            .map(|json| json.len())
            .unwrap_or_default(),
        SessionEvent::ExecSessionUpdated { exec, .. } => exec.output_preview.len(),
        SessionEvent::TimelineAppended { block, .. } => serde_json::to_string(block)
            .map(|json| json.len())
            .unwrap_or_default(),
        SessionEvent::TimelineTruncated {
            removed_turn_ids, ..
        } => removed_turn_ids
            .iter()
            .map(|turn| turn.as_str().len())
            .sum(),
        _ => 0,
    }
}

impl ReplayRing {
    pub(crate) fn current_seq(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_seq
    }

    pub(crate) fn emit(
        &self,
        events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
        server_ts_ms: u64,
        event: SessionEvent,
    ) {
        let mut ring = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let seq = ring
            .last_seq
            .checked_add(1)
            .expect("session event seq overflow");
        ring.last_seq = seq;
        let frame = SessionEventFrame {
            meta: qaqh_ringing_v3::FrameMeta {
                seq,
                server_ts_ms,
                delivery: event.delivery(),
            },
            event,
        };
        let footprint = frame_footprint(&frame);
        ring.bytes += footprint;
        ring.frames.push_back(frame.clone());
        while ring.frames.len() > REPLAY_FRAME_CAP
            || (ring.frames.len() > 1 && ring.bytes > REPLAY_BYTE_CAP)
        {
            let Some(evicted) = ring.frames.pop_front() else {
                break;
            };
            ring.bytes = ring.bytes.saturating_sub(frame_footprint(&evicted));
        }
        let _ = events.send(frame);
    }

    pub(crate) fn attach_after(
        &self,
        events: &tokio::sync::broadcast::Sender<SessionEventFrame>,
        after_seq: Option<u64>,
    ) -> AttachResult {
        let ring = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let attach_seq = ring.last_seq;
        let receiver = events.subscribe();
        let replay = match after_seq {
            Some(since_seq) => slice_after_locked(&ring, since_seq),
            None => ReplaySlice {
                frames: Vec::new(),
                watermark: None,
                gap: false,
            },
        };
        AttachResult {
            attach_seq,
            replay,
            receiver,
        }
    }

    pub(crate) fn slice_after(&self, after_seq: Option<u64>) -> ReplaySlice {
        let ring = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(since_seq) = after_seq else {
            return ReplaySlice {
                frames: Vec::new(),
                watermark: None,
                gap: false,
            };
        };
        slice_after_locked(&ring, since_seq)
    }
}

fn slice_after_locked(ring: &RingState, since_seq: u64) -> ReplaySlice {
    let newest = ring.last_seq;
    let oldest = ring
        .frames
        .front()
        .map_or(newest.saturating_add(1), |frame| frame.meta.seq);
    if since_seq > newest || since_seq.saturating_add(1) < oldest {
        return ReplaySlice {
            frames: Vec::new(),
            watermark: None,
            gap: true,
        };
    }
    let frames: Vec<SessionEventFrame> = ring
        .frames
        .iter()
        .filter(|frame| frame.meta.seq > since_seq)
        .cloned()
        .collect();
    let watermark = frames.last().map(|frame| frame.meta.seq);
    if let Some(back) = ring.frames.back() {
        debug_assert!(watermark.is_none_or(|last| last == back.meta.seq));
    }
    ReplaySlice {
        frames,
        watermark,
        gap: false,
    }
}

pub struct ReplaySlice {
    pub frames: Vec<SessionEventFrame>,

    pub watermark: Option<u64>,

    pub gap: bool,
}

pub struct AttachResult {
    pub attach_seq: u64,
    pub replay: ReplaySlice,
    pub receiver: tokio::sync::broadcast::Receiver<SessionEventFrame>,
}
