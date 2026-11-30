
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
    pub(crate) fn push(&self, frame: SessionEventFrame) {
        let footprint = frame_footprint(&frame);
        let mut ring = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ring.bytes += footprint;
        ring.frames.push_back(frame);
        while ring.frames.len() > REPLAY_FRAME_CAP
            || (ring.frames.len() > 1 && ring.bytes > REPLAY_BYTE_CAP)
        {
            let Some(evicted) = ring.frames.pop_front() else {
                break;
            };
            ring.bytes = ring.bytes.saturating_sub(frame_footprint(&evicted));
        }
    }

    pub(crate) fn slice_after(&self, after_seq: Option<u64>) -> ReplaySlice {
        let ring = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(after) = after_seq else {
            return ReplaySlice {
                frames: Vec::new(),
                watermark: None,
                gap: false,
            };
        };
        let (Some(head), Some(back)) = (ring.frames.front(), ring.frames.back()) else {

            return ReplaySlice {
                frames: Vec::new(),
                watermark: None,
                gap: false,
            };
        };
        if head.meta.seq > after {

            return ReplaySlice {
                frames: Vec::new(),
                watermark: None,
                gap: true,
            };
        }
        let frames: Vec<SessionEventFrame> = ring
            .frames
            .iter()
            .filter(|frame| frame.meta.seq >= after)
            .cloned()
            .collect();
        let watermark = frames.last().map(|frame| frame.meta.seq);
        debug_assert!(watermark.is_none_or(|last| last == back.meta.seq));
        ReplaySlice {
            frames,
            watermark,
            gap: false,
        }
    }
}

pub struct ReplaySlice {
    pub frames: Vec<SessionEventFrame>,

    pub watermark: Option<u64>,

    pub gap: bool,
}

pub struct AttachResult {
    pub replay: ReplaySlice,
    pub receiver: tokio::sync::broadcast::Receiver<SessionEventFrame>,
}
