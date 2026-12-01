
use std::collections::HashSet;

use rusqlite::{Connection, Transaction};

use super::DbError;

pub const WAL_SIZE_LIMIT_BYTES: i64 = 16 * 1024 * 1024;

pub const PAGE_CACHE_KIB: i64 = 1024;

const RECLAIM_MIN_FREELIST_PAGES: i64 = 1024;
const RECLAIM_MIN_FREELIST_PERCENT: i64 = 30;

const CHECKPOINT_TRUNCATE_MIN_WAL_PAGES: i64 = 64;

pub fn configure_journal_size_limit(conn: &Connection) -> Result<(), DbError> {
    conn.pragma_update(None, "journal_size_limit", WAL_SIZE_LIMIT_BYTES)?;
    let actual: i64 = conn.query_row("PRAGMA journal_size_limit", [], |row| row.get(0))?;
    if actual != WAL_SIZE_LIMIT_BYTES {
        return Err(DbError::JournalSizeLimit {
            actual,
            expected: WAL_SIZE_LIMIT_BYTES,
        });
    }
    Ok(())
}

pub fn configure_page_cache(conn: &Connection) -> Result<(), DbError> {
    conn.pragma_update(None, "cache_size", -PAGE_CACHE_KIB)?;
    let actual: i64 = conn.query_row("PRAGMA cache_size", [], |row| row.get(0))?;
    if actual != -PAGE_CACHE_KIB {
        return Err(DbError::PageCacheSize {
            actual,
            expected: -PAGE_CACHE_KIB,
        });
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

pub fn shrink_memory(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch("PRAGMA shrink_memory;")?;
    Ok(())
}

pub fn checkpoint_truncate(conn: &mut Connection) -> Result<(), DbError> {
    let (busy, _log_pages, _checkpointed_pages): (i64, i64, i64) = conn.query_row(
        "PRAGMA wal_checkpoint(TRUNCATE)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if busy != 0 {
        log::debug!("[db:maintenance] wal_checkpoint(TRUNCATE) busy; wal kept for next window");
    }
    Ok(())
}

pub fn reclaim_if_fragmented(conn: &mut Connection) -> Result<bool, DbError> {
    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let freelist: i64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
    if page_count <= 0
        || freelist < RECLAIM_MIN_FREELIST_PAGES
        || freelist * 100 / page_count < RECLAIM_MIN_FREELIST_PERCENT
    {
        return Ok(false);
    }
    conn.execute("VACUUM", [])?;
    Ok(true)
}

pub(crate) fn checkpoint_after_delete(conn: &mut Connection, session_id: &str) {
    let (busy, wal_frames, _checkpointed): (i64, i64, i64) =
        match conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        }) {
            Ok(value) => value,
            Err(error) => {
                log::error!(
                    "[db:maintenance] wal probe after delete {session_id}: {error}"
                );
                return;
            }
        };
    let _ = busy;
    if wal_frames >= CHECKPOINT_TRUNCATE_MIN_WAL_PAGES
        && let Err(error) = checkpoint_truncate(conn)
    {
        log::error!("[db:maintenance] wal checkpoint after delete {session_id}: {error}");
    }
    match reclaim_if_fragmented(conn) {
        Ok(true) => {
            log::info!("[db:maintenance] reclaimed fragmented pages after deleting {session_id}");
            if let Err(error) = checkpoint_truncate(conn) {
                log::error!(
                    "[db:maintenance] post-reclaim wal checkpoint for {session_id}: {error}"
                );
            }
        }
        Ok(false) => {}
        Err(error) => {
            log::error!("[db:maintenance] space reclaim after delete {session_id}: {error}")
        }
    }
}

pub(crate) fn collect_dangling_candidates(
    tx: &Transaction<'_>,
    session_id: &str,
    target_seq: i64,
) -> Result<Vec<String>, DbError> {
    let doomed = "(SELECT turn_id FROM turns WHERE session_id = ?1 AND seq >= ?2)";
    let mut candidates: HashSet<String> = HashSet::new();
    {
        let mut stmt = tx.prepare(&format!(
            "SELECT output_content_id FROM tool_calls
             WHERE session_id = ?1 AND turn_id IN {doomed}"
        ))?;
        let rows =
            stmt.query_map(rusqlite::params![session_id, target_seq], |row| {
                row.get::<_, Option<String>>(0)
            })?;
        for row in rows {
            if let Some(reference) = row? {
                candidates.insert(super::contents::bare_content_id(&reference).to_string());
            }
        }
    }
    {
        let mut stmt = tx.prepare(&format!(
            "SELECT output_content_id FROM exec_sessions
             WHERE session_id = ?1 AND origin_turn_id IN {doomed}"
        ))?;
        let rows = stmt.query_map(rusqlite::params![session_id, target_seq], |row| {
            row.get::<_, Option<String>>(0)
        })?;
        for row in rows {
            if let Some(reference) = row? {
                candidates.insert(super::contents::bare_content_id(&reference).to_string());
            }
        }
    }
    Ok(candidates.into_iter().collect())
}

pub(crate) fn delete_orphan_session_contents(
    tx: &Transaction<'_>,
    session_id: &str,
    candidates: &[String],
) -> Result<usize, DbError> {

    const BARE_REF: &str =
        "CASE WHEN {col} LIKE 'sha256:%' THEN substr({col}, 8) ELSE {col} END";
    let mut deleted = 0usize;
    for content_id in candidates {
        deleted += tx.execute(
            &format!(
                "DELETE FROM session_contents WHERE session_id = ?1 AND content_id = ?2
                 AND NOT EXISTS (
                     SELECT 1 FROM tool_calls tc
                     WHERE tc.session_id = ?1
                       AND {out} = ?2
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM exec_sessions es
                     WHERE es.session_id = ?1 AND {content} = ?2
                 )
                 AND NOT EXISTS (
                     SELECT 1 FROM blocks b
                     WHERE b.session_id = ?1 AND instr(b.payload_json, ?2) > 0
                 )",
                out = BARE_REF.replace("{col}", "tc.output_content_id"),
                content = BARE_REF.replace("{col}", "es.output_content_id"),
            ),
            rusqlite::params![session_id, content_id],
        )?;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::super::Db;
    use super::*;
    use crate::owner::OwnerDirectory;
    use std::path::Path;

    #[test]
    fn journal_size_limit_is_capped_at_16mib_after_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        let actual: i64 = db
            .read_blocking(|conn| {
                conn.query_row("PRAGMA journal_size_limit", [], |row| row.get(0))
                    .map_err(super::DbError::from)
            })
            .expect("pragma read");
        assert_eq!(actual, WAL_SIZE_LIMIT_BYTES);
    }

    #[test]
    fn deleting_a_blob_heavy_session_reclaims_disk_space() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("qaqh.db");
        let owners = OwnerDirectory::open(&path).expect("open owners db");
        owners
            .ensure_session("SES-BIG", None, false)
            .expect("ensure session");
        let blob = vec![0xABu8; 5 * 1024 * 1024];
        let blob_len = blob.len();
        owners
            .db()
            .write_blocking(move |conn| {
                crate::db::contents::put_session_content(
                    conn,
                    "SES-BIG",
                    &"a".repeat(64),
                    "application/octet-stream",
                    &blob,
                    false,
                )
            })
            .expect("put 5MiB blob");
        let size_before = file_len(&path);
        assert!(size_before >= blob_len as u64, "大 BLOB 必须已写入主库");

        owners.delete_session_tree("SES-BIG").expect("delete tree");

        let size_after = file_len(&path);
        assert!(
            size_after < size_before,
            "删除大 BLOB 会话后主库必须物理回落(旧实现残留空闲页不回落): \
             {size_before} -> {size_after}"
        );
        let freelist: i64 = owners
            .db()
            .read_blocking(|conn| {
                conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))
                    .map_err(super::DbError::from)
            })
            .expect("freelist read");
        assert!(
            freelist < RECLAIM_MIN_FREELIST_PAGES,
            "高碎片必须已被阈值回收:剩余 freelist = {freelist}"
        );
    }

    #[test]
    fn checkpoint_truncate_zeroes_the_wal_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("qaqh.db");
        let db = Db::open(&path).expect("open");

        db.write_blocking(|conn| {
            conn.execute(
                "INSERT INTO workspaces (workspace_id, path, title, order_index)
                 VALUES ('w1', '/tmp/w1', 'w1', 1)",
                [],
            )
            .map_err(super::DbError::from)
        })
        .expect("write");
        let wal_path = format!("{}-wal", path.display());
        let wal = Path::new(&wal_path);
        assert!(
            wal.metadata().expect("wal must exist").len() > 0,
            "前置:写事务后 -wal 必须非空"
        );
        db.write_blocking(|conn| checkpoint_truncate(conn))
            .expect("checkpoint");
        assert_eq!(
            wal.metadata().expect("wal must exist").len(),
            0,
            "TRUNCATE checkpoint 必须把 -wal 截断回 0 字节"
        );
    }

    #[test]
    fn reclaim_skips_when_fragmentation_is_below_threshold() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut conn = rusqlite::Connection::open(dir.path().join("qaqh.db")).expect("open");
        conn.execute("CREATE TABLE t (x TEXT)", []).expect("table");
        conn.execute("INSERT INTO t VALUES ('hello')", [])
            .expect("row");
        let reclaimed = reclaim_if_fragmented(&mut conn).expect("reclaim");
        assert!(!reclaimed, "碎片低于阈值必须跳过回收");
    }

    fn file_len(path: &Path) -> u64 {
        std::fs::metadata(path).expect("db file").len()
    }
}
