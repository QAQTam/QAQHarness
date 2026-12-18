
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use qaqh_protocol::SessionId;
use qaqh_protocol::SessionEvent;

use crate::db::{self as db_store, Db, DbError};

pub struct OwnerDirectory {
    db: Arc<Db>,
    owners: Mutex<HashMap<String, Arc<SessionOwner>>>,
    event_sink: super::SessionEventSinkSlot,
}

use super::lifecycle::SessionOwner;

impl OwnerDirectory {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<OwnerDirectory, DbError> {
        let db = Arc::new(Db::open(path)?);
        let recovery = db.write_blocking(db_store::exec_sessions::recover_after_restart)?;
        if recovery.total() > 0 {
            log::info!(
                "[owner] recovered interrupted state after daemon restart: {} exec sessions, {} tool calls, {} turns, {} interactions",
                recovery.exec_sessions,
                recovery.tool_calls,
                recovery.turns,
                recovery.interactions,
            );
        }
        Ok(Self {
            db,
            owners: Mutex::new(HashMap::new()),
            event_sink: Arc::new(std::sync::RwLock::new(None)),
        })
    }

    /// 安装全局会话事件观察者（所有既有与未来 `SessionOwner` 共用同一槽位）。
    pub fn set_event_sink(&self, sink: super::SessionEventSink) {
        *self
            .event_sink
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    pub fn allocate_session(&self) -> String {
        format!("ses_{}", ulid::Ulid::generate())
    }

    pub fn delete_session_resources(&self, session_id: &str) -> Result<(), String> {
        let mut components = std::path::Path::new(session_id).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
            || session_id.contains('\\')
        {
            return Err("session resource id must be one normal path component".into());
        }
        let data_dir = self.db.path().parent().unwrap_or(Path::new(".")).to_path_buf();
        for path in [
            data_dir.join("sessions").join(session_id),
            data_dir.join("workspace").join(session_id),
        ] {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "remove session resources {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn delete_session_tree(&self, session_id: &str) -> Result<Vec<String>, DbError> {
        let root = session_id.to_string();
        let ids = self.db.write_blocking(move |conn| {
            let ids = db_store::sessions::delete_session_tree(conn, &root)?;

            db_store::maintenance::checkpoint_after_delete(conn, &root);
            Ok::<Vec<String>, DbError>(ids)
        })?;
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for id in &ids {
            let Some(owner) = owners.remove(id) else {
                continue;
            };
            match SessionId::new(id.clone()) {
                Ok(session_id) => owner.publish_now(SessionEvent::SessionRemoved { session_id }),
                Err(error) => {
                    log::warn!("[owner] dropped session `{id}` without SessionRemoved: {error}")
                }
            }
        }
        Ok(ids)
    }

    pub fn shutdown_checkpoint(&self) {
        if let Err(error) = self.db.write_blocking(db_store::maintenance::checkpoint_truncate) {
            log::error!("[owner] shutdown wal checkpoint: {error}");
        }
    }

    pub fn get_or_create(&self, session_id: &str) -> Arc<SessionOwner> {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(
            owners
                .entry(session_id.to_string())
                .or_insert_with(|| {
                    Arc::new(SessionOwner::new(
                        session_id,
                        Arc::clone(&self.db),
                        Arc::clone(&self.event_sink),
                    ))
                }),
        )
    }

    pub fn take_session(&self, session_id: &str) -> Option<Arc<SessionOwner>> {
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        owners.remove(session_id)
    }

    pub fn peek(&self, session_id: &str) -> Option<Arc<SessionOwner>> {
        let owners = self
            .owners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        owners.get(session_id).cloned()
    }

    pub async fn create_session(
        &self,
        session: db_store::sessions::NewSession,
    ) -> Result<Arc<SessionOwner>, DbError> {
        let session_id = session.session_id.clone();
        self.db
            .write(move |conn| db_store::sessions::create_session(conn, &session))
            .await?;
        Ok(self.get_or_create(&session_id))
    }

    pub fn ensure_session(
        &self,
        session_id: &str,
        parent_session_id: Option<&str>,
        ephemeral: bool,
    ) -> Result<(), DbError> {
        let session_id = session_id.to_string();
        let parent = parent_session_id.map(str::to_string);
        self.db.write_blocking(move |conn| {
            db_store::sessions::ensure_session(conn, &session_id, parent.as_deref(), ephemeral)
        })
    }

    pub fn session_parent(&self, session_id: &str) -> Result<Option<String>, DbError> {
        let session_id = session_id.to_string();
        self.db
            .read_blocking(move |conn| db_store::sessions::session_parent(conn, &session_id))
    }

    pub fn set_ephemeral(&self, session_id: &str, ephemeral: bool) -> Result<(), DbError> {
        let owned = session_id.to_string();
        self.db.write_blocking(move |conn| {
            db_store::sessions::update_session_columns(
                conn,
                &owned,
                &db_store::sessions::SessionColumnPatch {
                    ephemeral: Some(ephemeral),
                    ..Default::default()
                },
            )
            .map(|_| ())
        })
    }

    pub fn session_children(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        let parent = parent_session_id.to_string();
        self.db
            .read_blocking(move |conn| db_store::sessions::child_session_ids(conn, &parent))
    }

    pub fn session_run_state(&self, session_id: &str) -> Result<SessionRunState, DbError> {
        let session_id = session_id.to_string();
        self.db.read_blocking(move |conn| {
            if !db_store::interactions::pending_interactions(conn, &session_id)?.is_empty() {
                return Ok::<_, rusqlite::Error>(SessionRunState::Waiting);
            }
            match db_store::turns::active_turn_phase(conn, &session_id)?.as_deref() {
                Some("waiting_user") => return Ok(SessionRunState::Waiting),
                Some("cancelling") => return Ok(SessionRunState::Cancelling),
                Some(_) => return Ok(SessionRunState::Running),
                None => {}
            }
            if db_store::sessions::turn_count(conn, &session_id)? > 0 {
                Ok(SessionRunState::Idle)
            } else {
                Ok(SessionRunState::NeverStarted)
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRunState {
    Running,
    Waiting,
    Cancelling,
    Idle,
    NeverStarted,
}
