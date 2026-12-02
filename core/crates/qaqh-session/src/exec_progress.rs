
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::db::{Db, DbError, exec_sessions};

pub(crate) const EXEC_PROGRESS_DB_MIN_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub(crate) struct ExecProgressSnapshot {
    next_offset: u64,
    output_preview: Arc<str>,
    preview_start_offset: u64,
    capture_omitted_bytes: u64,
    stream_dropped_bytes: u64,
}

impl ExecProgressSnapshot {
    pub(crate) fn new(
        next_offset: u64,
        output_preview: Arc<str>,
        preview_start_offset: u64,
        capture_omitted_bytes: u64,
        stream_dropped_bytes: u64,
    ) -> Self {
        Self {
            next_offset,
            output_preview,
            preview_start_offset,
            capture_omitted_bytes,
            stream_dropped_bytes,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProgressOutcome {

    Written,

    Deferred,

    Skipped,

    Failed,
}

#[derive(Default)]
pub(crate) struct ExecProgressGate {
    states: Mutex<HashMap<String, GateState>>,
}

#[derive(Default)]
struct GateState {
    last_write: Option<Instant>,
    pending: Option<ExecProgressSnapshot>,
}

impl ExecProgressGate {

    pub(crate) async fn observe(
        &self,
        db: &Db,
        exec_session_id: &str,
        snapshot: ExecProgressSnapshot,
    ) -> ProgressOutcome {
        let due = match self.lock() {
            Ok(mut states) => {
                let state = states
                    .entry(exec_session_id.to_string())
                    .or_default();
                let due = state
                    .last_write
                    .is_none_or(|last| last.elapsed() >= EXEC_PROGRESS_DB_MIN_INTERVAL);
                state.pending = Some(snapshot);
                due
            }
            Err(error) => {
                error.log("observe");
                return ProgressOutcome::Failed;
            }
        };
        if !due {
            return ProgressOutcome::Deferred;
        }
        self.flush_one(db, exec_session_id).await
    }

    pub(crate) async fn drain(&self, db: &Db) {
        let pending: Vec<(String, ExecProgressSnapshot)> = match self.lock() {
            Ok(states) => states
                .iter()
                .filter_map(|(id, state)| {
                    state
                        .pending
                        .clone()
                        .map(|snapshot| (id.clone(), snapshot))
                })
                .collect(),
            Err(error) => {
                error.log("barrier enumerate");
                return;
            }
        };
        for (exec_session_id, _snapshot) in pending {
            self.flush_one(db, &exec_session_id).await;
        }
    }

    pub(crate) async fn drain_one(&self, db: &Db, exec_session_id: &str) {
        self.flush_one(db, exec_session_id).await;
        self.clear(exec_session_id);
    }

    pub(crate) fn clear(&self, exec_session_id: &str) {
        match self.lock() {
            Ok(mut states) => {
                states.remove(exec_session_id);
            }
            Err(error) => error.log("settle clear"),
        }
    }

    async fn flush_one(&self, db: &Db, exec_session_id: &str) -> ProgressOutcome {
        let snapshot = match self.lock() {
            Ok(mut states) => {
                let Some(state) = states.get_mut(exec_session_id) else {
                    return ProgressOutcome::Skipped;
                };
                match state.pending.clone() {
                    Some(snapshot) => snapshot,
                    None => return ProgressOutcome::Skipped,
                }
            }
            Err(error) => {
                error.log("flush");
                return ProgressOutcome::Failed;
            }
        };
        match write_progress(db, exec_session_id, &snapshot).await {
            Ok(true) => {
                if let Ok(mut states) = self.lock()
                    && let Some(state) = states.get_mut(exec_session_id)
                {
                    state.last_write = Some(Instant::now());
                    state.pending = None;
                }
                ProgressOutcome::Written
            }
            Ok(false) => {

                self.clear(exec_session_id);
                ProgressOutcome::Skipped
            }
            Err(error) => {

                log::error!(
                    "[owner] exec session {exec_session_id} progress write failed \
                     (pending retained for retry): {error}"
                );
                ProgressOutcome::Failed
            }
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, GateState>>, GatePoisoned> {
        self.states.lock().map_err(|_| GatePoisoned)
    }
}

struct GatePoisoned;

impl GatePoisoned {
    fn log(&self, where_: &str) {
        log::error!("[owner] exec progress gate poisoned at {where_}");
    }
}

async fn write_progress(
    db: &Db,
    exec_session_id: &str,
    snapshot: &ExecProgressSnapshot,
) -> Result<bool, DbError> {
    let row_id = exec_session_id.to_string();
    let preview = Arc::clone(&snapshot.output_preview);
    let next_offset = snapshot.next_offset;
    let preview_start_offset = snapshot.preview_start_offset;
    let capture_omitted_bytes = snapshot.capture_omitted_bytes;
    let stream_dropped_bytes = snapshot.stream_dropped_bytes;
    db.write(move |conn| {
        exec_sessions::update_exec_session_progress(
            conn,
            &row_id,
            next_offset,
            &preview,
            preview_start_offset,
            capture_omitted_bytes,
            stream_dropped_bytes,
        )
    })
    .await
}
