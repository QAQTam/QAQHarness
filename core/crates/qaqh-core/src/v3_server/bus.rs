
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use qaqh_protocol::{BlockId, ExecSessionId, SessionId, ToolCallId};
use qaqh_protocol::{DeliveryClass, FrameMeta, SessionEvent, SessionEventFrame};
use tokio::sync::{mpsc, watch};

use super::lock;
use super::now_ms;

pub(crate) const DEFAULT_RING_CAPACITY: usize = 4096;

pub(crate) const DEFAULT_SUBSCRIBER_QUEUE: usize = 1024;

pub(crate) enum SubscribeOutcome {

    Attached {

        replay: Vec<Arc<SessionEventFrame>>,

        live: mpsc::Receiver<Arc<SessionEventFrame>>,

        lagged: watch::Receiver<bool>,

        attach_seq: u64,
    },

    CursorGap {

        requested_since: u64,

        oldest_available: u64,

        newest: u64,
    },
}

struct BusInner {
    ring: VecDeque<Arc<SessionEventFrame>>,
    next_seq: u64,
    subscribers: BTreeMap<u64, Subscriber>,
    next_subscriber_id: u64,
}

struct Subscriber {
    tx: mpsc::Sender<Arc<SessionEventFrame>>,
    lag: watch::Sender<bool>,
}

pub(crate) struct EventBus {
    ring_capacity: usize,
    subscriber_queue: usize,
    inner: std::sync::Mutex<BusInner>,
}

impl EventBus {

    pub(crate) fn new(ring_capacity: usize, subscriber_queue: usize) -> Self {
        Self {
            ring_capacity: ring_capacity.max(1),
            subscriber_queue: subscriber_queue.max(1),
            inner: std::sync::Mutex::new(BusInner {
                ring: VecDeque::new(),
                next_seq: 0,
                subscribers: BTreeMap::new(),
                next_subscriber_id: 0,
            }),
        }
    }

    pub(crate) fn last_seq(&self) -> u64 {
        lock(&self.inner).next_seq
    }

    pub(crate) fn publish(&self, event: SessionEvent) -> u64 {
        self.publish_at(event, now_ms())
    }

    pub(crate) fn publish_at(&self, event: SessionEvent, server_ts_ms: u64) -> u64 {
        let mut inner = lock(&self.inner);
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let frame = Arc::new(SessionEventFrame {
            meta: FrameMeta {
                seq,
                server_ts_ms,
                delivery: event.delivery(),
            },
            event,
        });
        inner.ring.push_back(Arc::clone(&frame));
        while inner.ring.len() > self.ring_capacity {
            inner.ring.pop_front();
        }

        let mut dead = Vec::new();
        for (id, subscriber) in &inner.subscribers {
            if subscriber.tx.try_send(Arc::clone(&frame)).is_err() {

                subscriber.lag.send_replace(true);
                dead.push(*id);
            }
        }
        for id in dead {
            inner.subscribers.remove(&id);
        }
        seq
    }

    pub(crate) fn subscribe(&self, since_seq: u64) -> SubscribeOutcome {
        let mut inner = lock(&self.inner);
        let newest = inner.next_seq;
        let oldest = inner.ring.front().map_or(newest + 1, |f| f.meta.seq);
        if since_seq > newest || since_seq + 1 < oldest {
            return SubscribeOutcome::CursorGap {
                requested_since: since_seq,
                oldest_available: oldest,
                newest,
            };
        }
        let replay: Vec<Arc<SessionEventFrame>> = inner
            .ring
            .iter()
            .filter(|frame| frame.meta.seq > since_seq)
            .cloned()
            .collect();

        let (tx, live) = mpsc::channel(self.subscriber_queue);
        let (lag, lagged) = watch::channel(false);
        let id = inner.next_subscriber_id;
        inner.next_subscriber_id += 1;
        inner.subscribers.insert(id, Subscriber { tx, lag });

        SubscribeOutcome::Attached {
            replay,
            live,
            lagged,
            attach_seq: newest,
        }
    }

    #[cfg(test)]
    pub(crate) fn replay_after(&self, since_seq: u64) -> Vec<Arc<SessionEventFrame>> {
        let inner = lock(&self.inner);
        inner
            .ring
            .iter()
            .filter(|frame| frame.meta.seq > since_seq)
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn register_only(
        &self,
    ) -> (
        mpsc::Receiver<Arc<SessionEventFrame>>,
        watch::Receiver<bool>,
    ) {
        let mut inner = lock(&self.inner);
        let (tx, live) = mpsc::channel(self.subscriber_queue);
        let (lag, lagged) = watch::channel(false);
        let id = inner.next_subscriber_id;
        inner.next_subscriber_id += 1;
        inner.subscribers.insert(id, Subscriber { tx, lag });
        (live, lagged)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CoalesceKey {
    Answer(SessionId, BlockId),
    Reasoning(SessionId, BlockId),
    ExecOutput(SessionId, ExecSessionId),
    ToolArguments(SessionId, ToolCallId),
    ToolOutput(SessionId, ToolCallId),
}

struct MergedDelta {
    key: CoalesceKey,
    event: SessionEvent,
    meta: FrameMeta,
}

pub(crate) struct DeltaCoalescer {
    merged: Option<MergedDelta>,
}

impl DeltaCoalescer {

    pub(crate) fn new() -> Self {
        Self {
            merged: None,
        }
    }

    pub(crate) fn push(&mut self, frame: Arc<SessionEventFrame>) -> Vec<Arc<SessionEventFrame>> {

        if matches!(
            &frame.event,
            SessionEvent::ExecOutputDelta { spilled: true, .. }
        ) {
            let mut out = self.flush();
            out.push(frame);
            return out;
        }
        let Some(key) = coalesce_key(&frame.event) else {

            let mut out = self.flush();
            out.push(frame);
            return out;
        };
        let mut out = Vec::new();
        if let Some(merged) = self.merged.as_mut()
            && merged.key == key
            && can_merge(&merged.event, &frame.event)
        {
            merge_event(&mut merged.event, &frame.event);
            merged.meta = frame.meta;
            if matches!(
                &merged.event,
                SessionEvent::ToolArgumentsDelta {
                    args_complete: true,
                    ..
                }
            ) {
                return self.flush();
            }
            return out;
        }
        out.extend(self.flush());
        if matches!(
            &frame.event,
            SessionEvent::ToolArgumentsDelta {
                args_complete: true,
                ..
            }
        ) {
            out.push(frame);
            return out;
        }
        self.merged = Some(MergedDelta {
            key,
            event: frame.event.clone(),
            meta: frame.meta,
        });
        out
    }

    pub(crate) fn flush(&mut self) -> Vec<Arc<SessionEventFrame>> {
        match self.merged.take() {
            Some(merged) => vec![Arc::new(SessionEventFrame {
                meta: merged.meta,
                event: merged.event,
            })],
            None => Vec::new(),
        }
    }
}

fn coalesce_key(event: &SessionEvent) -> Option<CoalesceKey> {
    match event {
        SessionEvent::AnswerDelta {
            session_id,
            block_id,
            ..
        } => Some(CoalesceKey::Answer(session_id.clone(), block_id.clone())),
        SessionEvent::ReasoningDelta {
            session_id,
            block_id,
            ..
        } => Some(CoalesceKey::Reasoning(session_id.clone(), block_id.clone())),
        SessionEvent::ExecOutputDelta {
            session_id,
            exec_session_id,
            ..
        } => Some(CoalesceKey::ExecOutput(
            session_id.clone(),
            exec_session_id.clone(),
        )),
        SessionEvent::ToolArgumentsDelta {
            session_id,
            tool_call_id,
            ..
        } => Some(CoalesceKey::ToolArguments(
            session_id.clone(),
            tool_call_id.clone(),
        )),
        SessionEvent::ToolOutputDelta {
            session_id,
            tool_call_id,
            ..
        } => Some(CoalesceKey::ToolOutput(
            session_id.clone(),
            tool_call_id.clone(),
        )),
        _ => None,
    }
}

fn can_merge(target: &SessionEvent, incoming: &SessionEvent) -> bool {
    match (target, incoming) {
        (SessionEvent::AnswerDelta { .. }, SessionEvent::AnswerDelta { .. })
        | (SessionEvent::ReasoningDelta { .. }, SessionEvent::ReasoningDelta { .. })
        | (SessionEvent::ToolArgumentsDelta { .. }, SessionEvent::ToolArgumentsDelta { .. })
        | (SessionEvent::ToolOutputDelta { .. }, SessionEvent::ToolOutputDelta { .. }) => true,
        (
            SessionEvent::ExecOutputDelta {
                end_offset,
                spilled: false,
                ..
            },
            SessionEvent::ExecOutputDelta {
                start_offset,
                spilled: false,
                ..
            },
        ) => *end_offset == *start_offset,
        _ => false,
    }
}

fn merge_event(target: &mut SessionEvent, incoming: &SessionEvent) {
    match (target, incoming) {
        (
            SessionEvent::AnswerDelta { text, .. },
            SessionEvent::AnswerDelta {
                text: incoming_text,
                ..
            },
        )
        | (
            SessionEvent::ReasoningDelta { text, .. },
            SessionEvent::ReasoningDelta {
                text: incoming_text,
                ..
            },
        )
        | (
            SessionEvent::ToolOutputDelta { text, .. },
            SessionEvent::ToolOutputDelta {
                text: incoming_text,
                ..
            },
        ) => text.push_str(incoming_text),
        (
            SessionEvent::ToolArgumentsDelta {
                tool_name,
                delta,
                lines_added,
                lines_removed,
                target_files,
                preview,
                args_complete,
                ..
            },
            SessionEvent::ToolArgumentsDelta {
                tool_name: incoming_name,
                delta: incoming_delta,
                lines_added: incoming_added,
                lines_removed: incoming_removed,
                target_files: incoming_files,
                preview: incoming_preview,
                args_complete: incoming_complete,
                ..
            },
        ) => {
            if !incoming_name.is_empty() {
                *tool_name = incoming_name.clone();
            }
            delta.push_str(incoming_delta);
            *lines_added = *incoming_added;
            *lines_removed = *incoming_removed;
            *target_files = incoming_files.clone();
            if let Some(incoming_preview) = incoming_preview {
                let target_preview =
                    preview.get_or_insert_with(|| Box::new(qaqh_protocol::ToolArgumentsPreview {
                        description: None,
                        target_summary: None,
                    }));
                if incoming_preview.description.is_some() {
                    target_preview.description = incoming_preview.description.clone();
                }
                if incoming_preview.target_summary.is_some() {
                    target_preview.target_summary = incoming_preview.target_summary.clone();
                }
            }
            *args_complete = *incoming_complete;
        }
        (
            SessionEvent::ExecOutputDelta {
                end_offset, text, ..
            },
            SessionEvent::ExecOutputDelta {
                end_offset: incoming_end,
                text: incoming_text,
                ..
            },
        ) => {
            text.push_str(incoming_text);
            *end_offset = *incoming_end;
        }
        _ => {}
    }
}

#[derive(Debug, Default)]
pub(crate) struct DeltaLedger {

    pub(crate) bytes: AtomicU64,

    pub(crate) frames: AtomicU64,

    pub(crate) reliable_frames: AtomicU64,
}

impl DeltaLedger {

    pub(crate) fn record(&self, event: &SessionEvent) {
        if event.delivery() == DeliveryClass::Reliable {
            self.reliable_frames.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.frames.fetch_add(1, Ordering::Relaxed);
        let bytes = match event {
            SessionEvent::AnswerDelta { text, .. }
            | SessionEvent::ReasoningDelta { text, .. }
            | SessionEvent::ToolOutputDelta { text, .. } => text.len(),
            SessionEvent::ToolArgumentsDelta { delta, .. } => delta.len(),
            SessionEvent::ExecOutputDelta { text, .. } => text.len(),
            _ => 0,
        };
        self.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec_frame(
        seq: u64,
        start: u64,
        end: u64,
        text: &str,
        spilled: bool,
    ) -> Arc<SessionEventFrame> {
        Arc::new(SessionEventFrame {
            meta: FrameMeta {
                seq,
                server_ts_ms: seq,
                delivery: DeliveryClass::Replaceable,
            },
            event: SessionEvent::ExecOutputDelta {
                session_id: SessionId::new("ses-1").expect("id"),
                exec_session_id: ExecSessionId::new("execs_1").expect("id"),
                start_offset: start,
                end_offset: end,
                text: text.to_string(),
                spilled,
            },
        })
    }

    #[test]
    fn coalescer_never_drops_gapped_or_spilled_exec_deltas() {
        let mut coalescer = DeltaCoalescer::new();

        assert!(coalescer.push(exec_frame(1, 0, 3, "aaa", false)).is_empty());
        assert!(coalescer.push(exec_frame(2, 3, 6, "bbb", false)).is_empty());

        let flushed_on_gap = coalescer.push(exec_frame(3, 10, 15, "ccccc", false));
        assert_eq!(flushed_on_gap.len(), 1);
        match &flushed_on_gap[0].event {
            SessionEvent::ExecOutputDelta {
                start_offset,
                end_offset,
                text,
                spilled,
                ..
            } => {
                assert_eq!((*start_offset, *end_offset, *spilled), (0, 6, false));
                assert_eq!(text, "aaabbb");
            }
            other => panic!("意外帧：{other:?}"),
        }

        let out_on_spill = coalescer.push(exec_frame(4, 15, 20, "ddddd", true));
        assert_eq!(out_on_spill.len(), 2);
        match &out_on_spill[0].event {
            SessionEvent::ExecOutputDelta {
                start_offset,
                end_offset,
                text,
                spilled,
                ..
            } => {
                assert_eq!((*start_offset, *end_offset, *spilled), (10, 15, false));
                assert_eq!(text, "ccccc");
            }
            other => panic!("意外帧：{other:?}"),
        }
        match &out_on_spill[1].event {
            SessionEvent::ExecOutputDelta {
                start_offset,
                end_offset,
                text,
                spilled,
                ..
            } => {
                assert_eq!((*start_offset, *end_offset, *spilled), (15, 20, true));
                assert_eq!(text, "ddddd");
            }
            other => panic!("意外帧：{other:?}"),
        }
        assert!(coalescer.flush().is_empty());
    }
}
