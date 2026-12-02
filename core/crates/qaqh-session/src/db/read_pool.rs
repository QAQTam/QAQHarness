
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use super::DbError;

const READ_POOL_CAPACITY: usize = 2;
const READ_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct ReadPool {
    path: PathBuf,
    state: Mutex<PoolState>,
    released: Condvar,
}

struct PoolState {

    idle: Vec<Connection>,

    opened: usize,
}

impl ReadPool {

    pub(crate) fn new(path: PathBuf, prewarmed: Option<Connection>) -> ReadPool {
        let (idle, opened) = match prewarmed {
            Some(conn) => (vec![conn], 1),
            None => (Vec::new(), 0),
        };
        ReadPool {
            path,
            state: Mutex::new(PoolState { idle, opened }),
            released: Condvar::new(),
        }
    }

    fn open_read_only(&self) -> Result<Connection, DbError> {
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|source| DbError::Open {
            path: self.path.clone(),
            source,
        })?;
        conn.busy_timeout(READ_BUSY_TIMEOUT)?;

        super::maintenance::configure_journal_size_limit(&conn)?;
        super::maintenance::configure_page_cache(&conn)?;
        Ok(conn)
    }

    pub(crate) fn with<T, E, F>(&self, f: F) -> Result<T, DbError>
    where
        E: Into<DbError>,
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        let mut lease = Lease::acquire(self)?;
        let outcome = f(lease.connection()).map_err(Into::into);
        lease.poisoned = outcome
            .as_ref()
            .err()
            .is_some_and(is_connection_fatal);
        outcome
    }
}

fn is_connection_fatal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::Sql(rusqlite::Error::SqliteFailure(failure, _))
            if matches!(
                failure.code,
                rusqlite::ErrorCode::DatabaseCorrupt
                    | rusqlite::ErrorCode::NotADatabase
                    | rusqlite::ErrorCode::OutOfMemory
            )
    )
}

struct Lease<'a> {
    pool: &'a ReadPool,
    conn: Option<Connection>,
    poisoned: bool,
}

impl<'a> Lease<'a> {
    fn acquire(pool: &'a ReadPool) -> Result<Lease<'a>, DbError> {
        let mut state = pool
            .state
            .lock()
            .map_err(|_| DbError::ReadLockPoisoned)?;
        loop {
            if let Some(conn) = state.idle.pop() {
                return Ok(Lease {
                    pool,
                    conn: Some(conn),
                    poisoned: false,
                });
            }
            if state.opened < READ_POOL_CAPACITY {
                state.opened += 1;
                drop(state);
                return match pool.open_read_only() {
                    Ok(conn) => Ok(Lease {
                        pool,
                        conn: Some(conn),
                        poisoned: false,
                    }),
                    Err(error) => {
                        let mut state = pool
                            .state
                            .lock()
                            .map_err(|_| DbError::ReadLockPoisoned)?;
                        state.opened -= 1;
                        pool.released.notify_one();
                        Err(error)
                    }
                };
            }

            state = pool
                .released
                .wait(state)
                .map_err(|_| DbError::ReadLockPoisoned)?;
        }
    }

    fn connection(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("lease holds its connection until Drop")
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        let Ok(mut state) = self.pool.state.lock() else {

            drop(conn);
            return;
        };
        if self.poisoned {

            state.opened -= 1;
        } else {
            state.idle.push(conn);
        }
        self.pool.released.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::super::Db;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn two_concurrent_reads_run_in_parallel_not_serialized() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(Db::open(dir.path().join("qaqh.db")).expect("open"));
        let start = Instant::now();
        let mut joins = Vec::new();
        for _ in 0..2 {
            let db = Arc::clone(&db);
            joins.push(std::thread::spawn(move || {
                db.read_blocking(|conn| {
                    std::thread::sleep(Duration::from_millis(100));
                    conn.query_row("SELECT 40 + 2", [], |row| row.get::<_, i64>(0))
                        .map_err(super::DbError::from)
                })
                .expect("read")
            }));
        }
        for join in joins {
            join.join().expect("join");
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "2 条只读连接（池容量上限）必须并行执行:实际总耗时 {elapsed:?}(旧单锁实现 >= 200ms)"
        );
    }

    #[test]
    fn sqlite_connections_enforce_1mib_cache_size_and_pool_cap_2() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        let write_cache = db
            .write_blocking(|conn| {
                conn.query_row("PRAGMA cache_size", [], |row| row.get::<_, i64>(0))
                    .map_err(super::DbError::from)
            })
            .expect("write cache_size");
        assert_eq!(write_cache, -1024, "写连接页缓存必须收敛到 1 MiB");
        let read_cache = db
            .read_blocking(|conn| {
                conn.query_row("PRAGMA cache_size", [], |row| row.get::<_, i64>(0))
                    .map_err(super::DbError::from)
            })
            .expect("read cache_size");
        assert_eq!(read_cache, -1024, "只读连接页缓存必须收敛到 1 MiB");
        assert_eq!(super::READ_POOL_CAPACITY, 2, "只读连接池容量必须为 2");
    }

    #[test]
    fn leases_queue_when_pool_is_exhausted_then_drain() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;

        const THREADS: usize = 8;
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Arc::new(Db::open(dir.path().join("qaqh.db")).expect("open"));
        let barrier = Arc::new(Barrier::new(THREADS));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let mut joins = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let db = Arc::clone(&db);
            let barrier = Arc::clone(&barrier);
            let active = Arc::clone(&active);
            let max_active = Arc::clone(&max_active);
            joins.push(std::thread::spawn(move || {
                barrier.wait();
                db.read_blocking(|conn| {
                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(current, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(40));
                    let value = conn
                        .query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
                        .map_err(super::DbError::from);
                    active.fetch_sub(1, Ordering::SeqCst);
                    value
                })
                .expect("read")
            }));
        }
        for join in joins {
            assert_eq!(join.join().expect("join"), 1);
        }
        assert_eq!(active.load(Ordering::SeqCst), 0, "全部借用归还后活跃数必须归零");
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            super::READ_POOL_CAPACITY,
            "8 线程并发持连接 40ms 必须精确打满池容量（2 条）且不超容(真实走过 Condvar::wait)"
        );

        let db2 = Arc::clone(&db);
        assert_eq!(
            db2.read_blocking(|conn| {
                conn.query_row("SELECT 2", [], |row| row.get::<_, i64>(0))
                    .map_err(super::DbError::from)
            })
            .expect("read"),
            2
        );
    }
}
