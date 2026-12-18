//! `command_receipts` 表访问单源（写命令幂等回执，V3 控制面专用）。

use rusqlite::{Connection, OptionalExtension};

use super::DbError;

/// 写命令回执行。`sync_reply` 为 `ControlReply` 的 postcard 字节（BLOB 存 `sync_result_json` 列）。
#[derive(Debug, Clone)]
pub struct ReceiptRow {
    pub command_id: String,
    pub fingerprint: String,
    pub client_session_id: Option<String>,
    pub state: String,
    pub sync_reply: Option<Vec<u8>>,
    pub accepted_at_ms: i64,
}

const COLUMNS: &str = "command_id, fingerprint, client_session_id, state, sync_result_json, accepted_at_ms";

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReceiptRow> {
    Ok(ReceiptRow {
        command_id: row.get(0)?,
        fingerprint: row.get(1)?,
        client_session_id: row.get(2)?,
        state: row.get(3)?,
        sync_reply: row.get(4)?,
        accepted_at_ms: row.get(5)?,
    })
}

pub fn get(conn: &Connection, command_id: &str) -> Result<Option<ReceiptRow>, DbError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM command_receipts WHERE command_id = ?1"),
            [command_id],
            map_row,
        )
        .optional()?)
}

pub fn upsert(conn: &Connection, row: &ReceiptRow) -> Result<(), DbError> {
    conn.execute(
        "INSERT OR REPLACE INTO command_receipts \
         (command_id, fingerprint, client_session_id, state, sync_result_json, accepted_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            row.command_id,
            row.fingerprint,
            row.client_session_id,
            row.state,
            row.sync_reply,
            row.accepted_at_ms,
        ],
    )?;
    Ok(())
}

pub fn update_state(
    conn: &Connection,
    command_id: &str,
    state: &str,
    sync_reply: Option<&[u8]>,
) -> Result<usize, DbError> {
    let changed = conn.execute(
        "UPDATE command_receipts SET state = ?2, sync_result_json = ?3 WHERE command_id = ?1",
        rusqlite::params![command_id, state, sync_reply],
    )?;
    Ok(changed)
}

pub fn delete_expired(conn: &Connection, cutoff_ms: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM command_receipts WHERE accepted_at_ms < ?1",
        [cutoff_ms],
    )?)
}

pub fn prune_oldest_over(conn: &Connection, max_entries: usize) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM command_receipts WHERE command_id IN (\
           SELECT command_id FROM command_receipts ORDER BY accepted_at_ms ASC \
           LIMIT MAX((SELECT COUNT(*) FROM command_receipts) - ?1, 0)\
         )",
        [max_entries as i64],
    )?)
}
