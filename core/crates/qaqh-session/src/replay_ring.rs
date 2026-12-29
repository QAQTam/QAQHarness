use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use qaqh_protocol::{
    BlockView, ContentRef, ExecSessionSnapshot, SessionEvent, SessionEventFrame, ToolArtifactView,
    ToolCallView, ToolFailureView,
};

use crate::owner::EVENT_CHANNEL_CAPACITY;

const REPLAY_FRAME_CAP: usize = 2 * EVENT_CHANNEL_CAPACITY;
const REPLAY_BYTE_CAP: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct ReplayRing {
    state: Mutex<RingState>,
}

#[derive(Default)]
struct RingState {
    frames: VecDeque<Arc<SessionEventFrame>>,
    bytes: usize,
    last_seq: u64,
}

fn content_ref_bytes(content: &ContentRef) -> usize {
    match content {
        ContentRef::Inline { text } => text.len(),
        ContentRef::Windowed { preview, .. } => preview.len(),
        ContentRef::Blob { .. } => 0,
    }
}

fn optional_content_bytes(content: &Option<ContentRef>) -> usize {
    content.as_ref().map_or(0, content_ref_bytes)
}

fn artifact_view_bytes(view: &ToolArtifactView) -> usize {
    match view {
        ToolArtifactView::FileRead { path, content, .. } => path.len() + content_ref_bytes(content),
        ToolArtifactView::FileMutation { path, diff, .. } => path.len() + content_ref_bytes(diff),
        ToolArtifactView::ImageArtifact { source, mime, image } => {
            source.len() + mime.len() + content_ref_bytes(image)
        }
        ToolArtifactView::SearchHits {
            query,
            scope_path,
            glob,
            hits,
            ..
        } => {
            query.len()
                + scope_path.as_deref().map_or(0, str::len)
                + glob.as_deref().map_or(0, str::len)
                + hits
                    .iter()
                    .map(|hit| hit.path.len() + hit.excerpt.len())
                    .sum::<usize>()
        }
        ToolArtifactView::ExecOutput { output, .. } => content_ref_bytes(output),
        _ => 0,
    }
}

fn failure_view_bytes(failure: &ToolFailureView) -> usize {
    failure.stage.len()
        + failure.code.len()
        + failure.summary.len()
        + failure.recovery_hint.as_deref().map_or(0, str::len)
}

fn tool_call_bytes(call: &ToolCallView) -> usize {
    std::mem::size_of::<ToolCallView>()
        + call.tool_name.len()
        + call.description.as_deref().map_or(0, str::len)
        + call.target_summary.as_deref().map_or(0, str::len)
        + optional_content_bytes(&call.args)
        + optional_content_bytes(&call.output)
        + optional_content_bytes(&call.diff)
        + call.view.as_ref().map_or(0, artifact_view_bytes)
        + call.failure.as_ref().map_or(0, failure_view_bytes)
}

fn block_view_bytes(block: &BlockView) -> usize {
    std::mem::size_of::<BlockView>() + content_ref_bytes(&block.content)
}

fn exec_session_bytes(exec: &ExecSessionSnapshot) -> usize {
    std::mem::size_of::<ExecSessionSnapshot>()
        + exec.command.len()
        + exec.output_preview.len()
        + optional_content_bytes(&exec.output)
        + exec.cwd.as_deref().map_or(0, str::len)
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
        SessionEvent::ToolCallUpdated { call, .. } => tool_call_bytes(call),
        SessionEvent::ExecSessionUpdated { exec, .. } => exec_session_bytes(exec),
        SessionEvent::TimelineAppended { block, .. } => block_view_bytes(block),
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
        events: &tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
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
        let frame = Arc::new(SessionEventFrame {
            meta: qaqh_protocol::FrameMeta {
                seq,
                server_ts_ms,
                delivery: event.delivery(),
            },
            event,
        });
        let footprint = frame_footprint(&frame);
        ring.bytes += footprint;
        ring.frames.push_back(Arc::clone(&frame));
        while ring.frames.len() > REPLAY_FRAME_CAP
            || (ring.frames.len() > 1 && ring.bytes > REPLAY_BYTE_CAP)
        {
            let Some(evicted) = ring.frames.pop_front() else {
                break;
            };
            ring.bytes = ring.bytes.saturating_sub(frame_footprint(&evicted));
        }
        if ring.frames.capacity() > REPLAY_FRAME_CAP * 2 {
            ring.frames.shrink_to(REPLAY_FRAME_CAP);
        }
        let _ = events.send(frame);
    }

    pub(crate) fn attach_after(
        &self,
        events: &tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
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
    let frames: Vec<Arc<SessionEventFrame>> = ring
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
    pub frames: Vec<Arc<SessionEventFrame>>,

    pub watermark: Option<u64>,

    pub gap: bool,
}

pub struct AttachResult {
    pub attach_seq: u64,
    pub replay: ReplaySlice,
    pub receiver: tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use qaqh_protocol::{SessionId, ToolCallId, ToolCallStatus};

    fn big_tool_call(index: usize) -> SessionEvent {
        SessionEvent::ToolCallUpdated {
            session_id: SessionId::new("SES-REPLAY").unwrap(),
            call: Box::new(ToolCallView {
                tool_call_id: ToolCallId::new(format!("CALL-{index}")).unwrap(),
                turn_id: None,
                tool_name: "exec_command".to_string(),
                description: None,
                target_summary: None,
                status: ToolCallStatus::Succeeded,
                started_at_ms: 0,
                finished_at_ms: None,
                args: None,
                output: Some(ContentRef::Inline {
                    text: "x".repeat(32 * 1024),
                }),
                output_truncated: false,
                diff: None,
                code_delta: None,
                metrics: None,
                exec_session_id: None,
                interaction_id: None,
                effects: Vec::new(),
                view: None,
                failure: None,
            }),
        }
    }

    #[test]
    fn replay_ring_caps_bytes_at_2mib_without_json_serialization() {
        let ring = ReplayRing::default();
        let (events, _receiver) = tokio::sync::broadcast::channel(4);
        for index in 0..200 {
            ring.emit(&events, 1, big_tool_call(index));
        }
        let state = ring.state.lock().unwrap();
        assert!(
            state.bytes <= 2 * 1024 * 1024,
            "replay ring resident bytes {} exceeded the 2 MiB cap",
            state.bytes
        );
        assert!(
            state.frames.len() < 200,
            "replay ring kept every pushed frame: {}",
            state.frames.len()
        );
        assert!(state.frames.len() <= REPLAY_FRAME_CAP);
        assert!(state.frames.capacity() <= REPLAY_FRAME_CAP * 2);
    }
}
