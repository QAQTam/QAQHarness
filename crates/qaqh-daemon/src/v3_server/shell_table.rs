
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use qaqh_core_vocab::SessionId;
use qaqh_ringing_v3::ShellView;
use tokio::sync::{mpsc, watch};

use super::identity::DeviceKey;
use super::lock;
use super::state::ServerConfig;

struct ShellSink {
    tx: mpsc::Sender<(u64, Bytes)>,
    lag: watch::Sender<bool>,
}

pub(crate) struct ShellAttach {

    pub(crate) replay: Vec<(u64, Bytes)>,

    pub(crate) live: mpsc::Receiver<(u64, Bytes)>,

    pub(crate) lagged: watch::Receiver<bool>,

    pub(crate) attach_offset: u64,

    pub(crate) generation: u64,
}

struct ShellHistory {
    chunks: VecDeque<(u64, Bytes)>,
    bytes: usize,
    capacity: usize,
}

struct ShellInner {
    output_offset: u64,
    size: (u16, u16),
    history: ShellHistory,
    sinks: BTreeMap<u64, ShellSink>,
    next_viewer: u64,
}

pub(crate) struct ShellHandle {
    pub(crate) id: String,
    pub(crate) session_id: Option<SessionId>,
    pub(crate) owner: DeviceKey,
    exited: AtomicBool,
    inner: Mutex<ShellInner>,
}

impl ShellHandle {

    #[cfg(test)]
    pub(crate) fn output_offset(&self) -> u64 {
        lock(&self.inner).output_offset
    }

    pub(crate) fn view(&self) -> ShellView {
        let inner = lock(&self.inner);
        ShellView {
            shell_id: self.id.clone(),
            pid: 0,
            shell: "skeleton".to_string(),
            cwd: String::new(),
            cols: inner.size.0,
            rows: inner.size.1,
            output_offset: inner.output_offset,
            exited: self.exited.load(Ordering::SeqCst),
        }
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        lock(&self.inner).size = (cols, rows);
    }

    pub(crate) fn mark_exited(&self) {
        self.exited.store(true, Ordering::SeqCst);
        let mut inner = lock(&self.inner);
        for (_, sink) in std::mem::take(&mut inner.sinks) {
            sink.lag.send_replace(true);
        }
    }

    pub(crate) fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub(crate) fn push_output(&self, bytes: Bytes) {
        let mut inner = lock(&self.inner);
        let len = bytes.len() as u64;
        let start = inner.output_offset;
        inner.output_offset += len;

        inner.history.bytes += bytes.len();
        inner.history.chunks.push_back((start, bytes.clone()));
        while inner.history.bytes > inner.history.capacity {
            if let Some((_, dropped)) = inner.history.chunks.pop_front() {
                inner.history.bytes = inner.history.bytes.saturating_sub(dropped.len());
            } else {
                break;
            }
        }

        let mut dead = Vec::new();
        for (&viewer_id, sink) in &inner.sinks {
            if sink.tx.try_send((start, bytes.clone())).is_err() {
                sink.lag.send_replace(true);
                dead.push(viewer_id);
            }
        }
        for viewer_id in dead {
            inner.sinks.remove(&viewer_id);
        }
    }

    pub(crate) fn attach(&self, from_offset: u64, config: &ServerConfig) -> ShellAttach {
        let mut inner = lock(&self.inner);
        inner.next_viewer += 1;
        let generation = inner.next_viewer;
        let (tx, live) = mpsc::channel(config.shell_queue_chunks.max(1));
        let (lag, lagged) = watch::channel(false);

        let offset = inner.output_offset;
        let oldest = inner
            .history
            .chunks
            .front()
            .map(|(start, _)| *start)
            .unwrap_or(offset);
        let mut replay = Vec::new();
        if from_offset >= oldest {
            for (start, chunk) in &inner.history.chunks {
                if start + chunk.len() as u64 > from_offset {
                    replay.push((*start, chunk.clone()));
                }
            }
        }
        inner.sinks.insert(generation, ShellSink { tx, lag });

        ShellAttach {
            replay,
            live,
            lagged,
            attach_offset: offset,
            generation,
        }
    }

    pub(crate) fn detach(&self, generation: u64) {
        lock(&self.inner).sinks.remove(&generation);
    }
}

pub(crate) struct ShellTable {
    inner: Mutex<BTreeMap<String, Arc<ShellHandle>>>,
    next: AtomicU64,
}

impl ShellTable {

    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(BTreeMap::new()),
            next: AtomicU64::new(0),
        }
    }

    pub(crate) fn open(
        &self,
        session_id: Option<&SessionId>,
        owner: &DeviceKey,
        cols: u16,
        rows: u16,
        config: &ServerConfig,
    ) -> Arc<ShellHandle> {
        let ordinal = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let id = format!("shell-{ordinal:04}");
        let handle = Arc::new(ShellHandle {
            id: id.clone(),
            session_id: session_id.cloned(),
            owner: owner.clone(),
            exited: AtomicBool::new(false),
            inner: Mutex::new(ShellInner {
                output_offset: 0,
                size: (cols, rows),
                history: ShellHistory {
                    chunks: VecDeque::new(),
                    bytes: 0,
                    capacity: config.shell_history_bytes,
                },
                sinks: BTreeMap::new(),
                next_viewer: 0,
            }),
        });
        lock(&self.inner).insert(id, Arc::clone(&handle));
        handle
    }

    pub(crate) fn get(&self, id: &str) -> Option<Arc<ShellHandle>> {
        lock(&self.inner).get(id).cloned()
    }

    pub(crate) fn list(&self, owner: &DeviceKey, session_id: Option<&SessionId>) -> Vec<ShellView> {
        lock(&self.inner)
            .values()
            .filter(|handle| match session_id {
                Some(sid) => handle.session_id.as_ref() == Some(sid),
                None => &handle.owner == owner,
            })
            .map(|handle| handle.view())
            .collect()
    }

    pub(crate) fn close(&self, id: &str) -> bool {
        let handle = lock(&self.inner).remove(id);
        match handle {
            Some(handle) => {
                handle.mark_exited();
                true
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        lock(&self.inner).len()
    }
}
