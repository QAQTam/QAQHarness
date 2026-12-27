
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use rusqlite::{Connection, OpenFlags};
use tokio::sync::oneshot;

pub mod contents;
pub mod context_entries;
pub mod exec_sessions;
pub mod fork;
pub mod handoff;
pub mod interactions;
pub mod maintenance;
pub mod projection;
pub mod quota;
pub mod read_pool;
pub mod surfaces;
pub mod receipts;
pub mod schema;
pub mod sessions;
pub mod team;
pub mod timeline;
pub mod tool_calls;
pub mod todos;
pub mod turns;
pub mod util;
pub mod view;
#[cfg(test)]
mod view_tests;
pub mod workspace;
pub mod devices;
pub mod goals;

pub use contents::{
    bare_content_id, canonical_content_ref, copy_session_content, get_session_content,
    put_session_content, session_content_owners,
};

const MIN_SQLITE_VERSION: (u32, u32, u32) = (3, 51, 3);

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("create data dir {path}: {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("open database {path}: {source}")]
    Open {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("journal_mode returned {actual:?}, WAL not engaged")]
    WalNotEngaged { actual: Option<String> },
    #[error("synchronous is {actual}, expected FULL(2)")]
    SyncNotFull { actual: i64 },
    #[error("journal_size_limit is {actual}, expected {expected}")]
    JournalSizeLimit { actual: i64, expected: i64 },
    #[error("cache_size is {actual}, expected {expected}")]
    PageCacheSize { actual: i64, expected: i64 },
    #[error("sqlite {found} is older than required {required:?}")]
    SqliteTooOld {
        found: String,
        required: (u32, u32, u32),
    },
    #[error("[QAQH_DB_UNSUPPORTED_SCHEMA] schema version {found} is not supported (expected {expected}); 旧版本数据库不兼容，请删除该数据库文件后重新初始化（Fail-Closed，拒绝自动迁移）: delete the database file to recreate it")]
    UnsupportedSchema { found: u32, expected: u32 },
    #[error("timeline cursor is stale: expected epoch {expected}, found {found}")]
    StaleCursor { expected: u64, found: u64 },
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("write executor stopped")]
    ExecutorStopped,
    #[error("read connection poisoned")]
    ReadLockPoisoned,
    #[error("session {session_id} not found")]
    SessionNotFound { session_id: String },
    #[error("turn {turn_id} not found in session {session_id}")]
    TurnNotFound { session_id: String, turn_id: String },
    #[error("session {session_id} has an active turn {turn_id}; truncate requires an idle session")]
    TruncateConflict { session_id: String, turn_id: String },
    #[error("session {session_id} already has an unfinished goal")]
    GoalExists { session_id: String },
    #[error("session {session_id} has no goal")]
    NoGoal { session_id: String },
    #[error("corrupt business row: {0}")]
    Corrupt(String),
    #[error("workspace operation: {0}")]
    Workspace(String),
}

impl DbError {

    pub fn is_disk_full(&self) -> bool {
        match self {
            DbError::Sql(rusqlite::Error::SqliteFailure(error, _)) => {
                error.code == rusqlite::ErrorCode::DiskFull
            }
            DbError::Open { source, .. } => matches!(
                source,
                rusqlite::Error::SqliteFailure(error, _)
                    if error.code == rusqlite::ErrorCode::DiskFull
            ),
            DbError::Io(error) => error.kind() == std::io::ErrorKind::StorageFull,
            DbError::CreateDir { source, .. } => source.kind() == std::io::ErrorKind::StorageFull,
            _ => false,
        }
    }
}

const GROUP_COMMIT_MAX_BATCH: usize = 32;

struct WriteJob {
    run: Box<dyn FnOnce(&mut Connection) + Send>,
    batchable: bool,
}

pub struct Db {
    path: PathBuf,
    write_tx: mpsc::Sender<WriteJob>,
    read_pool: Arc<read_pool::ReadPool>,
}

impl Db {

    pub fn open(path: impl AsRef<Path>) -> Result<Db, DbError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let mut write_conn = Connection::open(&path).map_err(|source| DbError::Open {
            path: path.clone(),
            source,
        })?;
        configure(&mut write_conn)?;

        let read_conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|source| DbError::Open {
            path: path.clone(),
            source,
        })?;
        read_conn.busy_timeout(std::time::Duration::from_secs(5))?;

        maintenance::configure_journal_size_limit(&read_conn)?;
        maintenance::configure_page_cache(&read_conn)?;
        let read_pool = Arc::new(read_pool::ReadPool::new(path.clone(), Some(read_conn)));

        schema::initialize(&mut write_conn)?;

        let write_tx = spawn_executor(write_conn)?;

        Ok(Db {
            path,
            write_tx,
            read_pool,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub async fn write<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        E: Into<DbError> + Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
    {
        self.write_inner(f, false).await
    }

    pub async fn write_batchable<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        E: Into<DbError> + Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
    {
        self.write_inner(f, true).await
    }

    async fn write_inner<T, E, F>(&self, f: F, batchable: bool) -> Result<T, DbError>
    where
        T: Send + 'static,
        E: Into<DbError> + Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        let job: Box<dyn FnOnce(&mut Connection) + Send> = Box::new(move |conn| {
            let _ = reply_tx.send(f(conn).map_err(Into::into));
        });
        self.write_tx
            .send(WriteJob {
                run: job,
                batchable,
            })
            .map_err(|_| DbError::ExecutorStopped)?;
        Ok(reply_rx.await.map_err(|_| DbError::ExecutorStopped)??)
    }

    pub async fn read<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        E: Into<DbError> + Send + 'static,
        F: FnOnce(&Connection) -> Result<T, E> + Send + 'static,
    {
        let pool = Arc::clone(&self.read_pool);
        tokio::task::spawn_blocking(move || pool.with(f))
            .await
            .map_err(|_| DbError::ExecutorStopped)?
    }

    pub fn write_blocking<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        E: Into<DbError> + Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
    {
        let (reply_tx, reply_rx) = mpsc::channel();
        let job: Box<dyn FnOnce(&mut Connection) + Send> = Box::new(move |conn| {
            let _ = reply_tx.send(f(conn).map_err(Into::into));
        });
        self.write_tx
            .send(WriteJob {
                run: job,
                batchable: false,
            })
            .map_err(|_| DbError::ExecutorStopped)?;
        reply_rx.recv().map_err(|_| DbError::ExecutorStopped)?
    }

    pub fn read_blocking<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        E: Into<DbError>,
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        self.read_pool.with(f)
    }
}

fn configure(conn: &mut Connection) -> Result<(), DbError> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;

    let journal_mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if journal_mode != "wal" {
        return Err(DbError::WalNotEngaged {
            actual: Some(journal_mode),
        });
    }

    conn.pragma_update(None, "synchronous", "FULL")?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |row| row.get(0))?;
    if sync != 2 {
        return Err(DbError::SyncNotFull { actual: sync });
    }

    conn.pragma_update(None, "foreign_keys", "ON")?;

    maintenance::configure_journal_size_limit(conn)?;
    maintenance::configure_page_cache(conn)?;

    let version: String = conn.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
    let parsed = parse_version(&version);
    if parsed < MIN_SQLITE_VERSION {
        return Err(DbError::SqliteTooOld {
            found: version,
            required: MIN_SQLITE_VERSION,
        });
    }

    Ok(())
}

fn parse_version(version: &str) -> (u32, u32, u32) {
    let mut parts = [0u32; 3];
    for (index, part) in version.split('.').take(3).enumerate() {
        parts[index] = part.parse().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2])
}

fn spawn_executor(mut conn: Connection) -> Result<mpsc::Sender<WriteJob>, DbError> {
    let (tx, rx) = mpsc::channel::<WriteJob>();
    std::thread::Builder::new()
        .name("qaqh-db-writer".into())
        .spawn(move || {
            let mut batch: Vec<WriteJob> = Vec::with_capacity(GROUP_COMMIT_MAX_BATCH);
            let mut pending: Option<WriteJob> = None;
            loop {
                let first = match pending.take() {
                    Some(job) => job,
                    None => match rx.recv() {
                        Ok(job) => job,
                        Err(_) => break,
                    },
                };
                if !first.batchable {
                    (first.run)(&mut conn);
                    continue;
                }
                batch.clear();
                batch.push(first);
                while batch.len() < GROUP_COMMIT_MAX_BATCH {
                    match rx.try_recv() {
                        Ok(next) if next.batchable => batch.push(next),
                        Ok(next) => {
                            pending = Some(next);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if batch.len() == 1 {
                    if let Some(only) = batch.pop() {
                        (only.run)(&mut conn);
                    }
                    continue;
                }
                if conn.execute_batch("BEGIN IMMEDIATE").is_ok() {
                    for job in batch.drain(..) {
                        (job.run)(&mut conn);
                    }
                    if let Err(error) = conn.execute_batch("COMMIT") {
                        log::error!("[db:writer] group commit failed: {error}");
                        let _ = conn.execute_batch("ROLLBACK");
                    }
                } else {
                    for job in batch.drain(..) {
                        (job.run)(&mut conn);
                    }
                }
            }
        })
        .map_err(DbError::Io)?;
    Ok(tx)
}
