
use std::sync::Arc;

use qaqh_protocol::{SessionEvent, SessionEventFrame, TranscriptPage};
use tokio::sync::mpsc;

use crate::db::{self as db_store, Db, DbError};
use crate::replay_ring::{AttachResult, ReplayRing, ReplaySlice};

use super::events::{attach_after, emit, replay_after};
use super::pump::OwnerPump;
use super::tool_lifecycle::ToolLifecycle;
use super::types::{MetadataPatchError, OwnerMsg, OwnerRequestFuture};

pub struct SessionOwner {
    pub(crate) session_id: String,
    pub(crate) db: Arc<Db>,
    pub(crate) events: tokio::sync::broadcast::Sender<Arc<SessionEventFrame>>,
    pub(crate) lifecycle_tx: mpsc::UnboundedSender<OwnerMsg>,
    pub(crate) replay: Arc<ReplayRing>,

    pub(crate) event_sink: super::SessionEventSinkSlot,

    pub(crate) pump_task: tokio::task::JoinHandle<()>,
}

impl Drop for SessionOwner {
    fn drop(&mut self) {
        self.pump_task.abort();
    }
}

impl SessionOwner {

    pub fn new(
        session_id: impl Into<String>,
        db: Arc<Db>,
        event_sink: super::SessionEventSinkSlot,
    ) -> SessionOwner {
        let session_id = session_id.into();
        let (events, _) = tokio::sync::broadcast::channel(super::EVENT_CHANNEL_CAPACITY);

        let (lifecycle_tx, lifecycle_rx) = mpsc::unbounded_channel();
        let replay = Arc::new(ReplayRing::default());
        let pump = Arc::new(OwnerPump {
            session_id: session_id.clone(),
            db: Arc::clone(&db),
            events: events.clone(),
            replay: Arc::clone(&replay),
            event_sink: Arc::clone(&event_sink),
            exec_progress: crate::exec_progress::ExecProgressGate::default(),
        });

        let pump_task = tokio::runtime::Handle::current()
            .spawn(super::run_pump_loop(Arc::clone(&pump), lifecycle_rx));
        SessionOwner {
            session_id,
            db,
            events,
            lifecycle_tx,
            replay,
            event_sink,
            pump_task,
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn title_state(&self) -> (Option<String>, Option<String>) {
        let session_id = self.session_id.clone();
        self.db
            .read_blocking(move |conn| {
                conn.query_row(
                    "SELECT title, title_source FROM sessions WHERE session_id = ?1",
                    [session_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
            })
            .ok()
            .map(|(title, source)| (title.filter(|title| !title.is_empty()), source))
            .unwrap_or((None, None))
    }

    pub fn lifecycle(&self) -> ToolLifecycle {
        ToolLifecycle {
            session_id: self.session_id.clone(),
            data_dir: self.db.path().parent().map(std::path::Path::to_path_buf),
            tx: self.lifecycle_tx.clone(),
        }
    }

    pub fn subscribe_v3(&self) -> tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>> {
        self.events.subscribe()
    }

    pub fn subscriber_count(&self) -> usize {
        self.events.receiver_count()
    }

    pub fn attach_after(&self, after_seq: Option<u64>) -> AttachResult {
        attach_after(&self.events, &self.replay, after_seq)
    }

    pub fn replay_after(&self, after_seq: Option<u64>) -> ReplaySlice {
        replay_after(&self.replay, after_seq)
    }

    pub fn current_seq(&self) -> u64 {
        self.replay.current_seq()
    }

    pub async fn snapshot(&self) -> Result<qaqh_protocol::SessionSnapshot, DbError> {
        self.snapshot_inner(u32::MAX).await
    }

    pub async fn snapshot_tailed(
        &self,
        tail_blocks: u32,
    ) -> Result<qaqh_protocol::SessionSnapshot, DbError> {
        self.snapshot_inner(tail_blocks).await
    }

    async fn snapshot_inner(
        &self,
        tail_blocks: u32,
    ) -> Result<qaqh_protocol::SessionSnapshot, DbError> {
        let watermark = self.current_seq();
        let session_id = self.session_id.clone();
        let mut snapshot = self
            .db
            .read(move |conn| db_store::view::load_session_snapshot(conn, &session_id, tail_blocks))
            .await?;
        snapshot.seq = watermark;
        Ok(snapshot)
    }

    pub async fn transcript_page(
        &self,
        before_ord: u64,
        limit: u32,
        timeline_epoch: u64,
    ) -> Result<TranscriptPage, DbError> {
        let session_id = self.session_id.clone();
        self.db
            .read(move |conn| {
                db_store::view::transcript_page(conn, &session_id, before_ord, limit, timeline_epoch)
            })
            .await
    }

    pub fn publish(&self, event: qaqh_protocol::SessionEvent) {
        self.send_request(move |pump| {
            Box::pin(async move {
                pump.emit(event);
                Ok(())
            })
        });
    }

    pub fn publish_now(&self, event: qaqh_protocol::SessionEvent) {
        super::notify_event_sink(&self.event_sink, &event);
        emit(&self.events, &self.replay, event);
    }

    pub async fn mark_handoff_sealed(&self) -> Result<(), DbError> {
        let session_id = self.session_id.clone();
        self.submit_request(move |pump| {
            Box::pin(async move {
                pump.db
                    .write(move |conn| db_store::handoff::mark_handoff_sealed(conn, &session_id))
                    .await?;
                Ok(())
            })
        })
        .await
    }

    pub async fn flush(&self) -> Result<(), DbError> {
        self.submit_request(move |pump| {
            Box::pin(async move {

                pump.exec_progress.drain(&pump.db).await;
                Ok(())
            })
        })
        .await
    }

    pub async fn update_metadata(
        &self,
        patch: db_store::sessions::SessionColumnPatch,
    ) -> Result<u64, MetadataPatchError> {
        let session_id = self.session_id.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_request(move |pump| {
            Box::pin(async move {
                let expected = patch.expected_settings_revision;
                let title = patch.title.clone();
                let owned = session_id.clone();
                let result = pump
                    .db
                    .write(move |conn| {
                        let changed =
                            db_store::sessions::update_session_columns(conn, &owned, &patch)?;
                        let revision = db_store::sessions::session_settings_revision(conn, &owned)?;
                        Ok::<_, DbError>((changed, revision))
                    })
                    .await
                    .map_err(|error| MetadataPatchError::Storage(error.to_string()))
                    .and_then(|(changed, revision)| {
                        let actual = revision.ok_or(MetadataPatchError::NotFound {
                            session_id: pump.session_id.clone(),
                        })?;
                        if changed == 0
                            && let Some(expected) = expected
                        {
                            return Err(MetadataPatchError::RevisionConflict { expected, actual });
                        }
                        Ok(actual)
                    });
                if result.is_ok() && title.is_some() {
                    pump.emit_with(|session_id| SessionEvent::SessionMetaChanged {
                        session_id,
                        title,
                    });
                }
                let _ = tx.send(result);
                Ok(())
            })
        });
        rx.await
            .map_err(|_| MetadataPatchError::Storage("owner pump stopped".into()))?
    }

    pub(crate) fn send_request(
        &self,
        request: impl FnOnce(Arc<OwnerPump>) -> OwnerRequestFuture + Send + 'static,
    ) {

        if let Err(error) = self.lifecycle_tx.send(OwnerMsg::Request(Box::new(request))) {
            log::error!("[owner] request dropped: {error}");
        }
    }

    pub(crate) async fn submit_request(
        &self,
        request: impl FnOnce(Arc<OwnerPump>) -> OwnerRequestFuture + Send + 'static,
    ) -> Result<(), DbError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self
            .lifecycle_tx
            .send(OwnerMsg::Request(Box::new(move |pump| {
                Box::pin(async move {
                    let result = request(pump).await;
                    let _ = tx.send(result);
                    Ok(())
                })
            })))
            .is_err()
        {
            return Err(DbError::Corrupt("owner pump stopped".into()));
        }
        rx.await
            .map_err(|_| DbError::Corrupt("owner pump dropped request".into()))?
    }
}
