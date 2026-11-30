
use rusqlite::{Connection, OptionalExtension};

use super::DbError;

#[derive(Debug, Clone)]
pub struct ReceiptRow {
    pub command_id: String,
    pub fingerprint: String,
    pub client_session_id: Option<String>,

    pub state: String,
    pub terminal_event_id: Option<String>,
    pub error_code: Option<String>,
    pub result_json: Option<String>,
    pub sync_result_json: Option<String>,
    pub accepted_at_ms: i64,
}

const COLUMNS: &str = "command_id, fingerprint, client_session_id, state, terminal_event_id, \
                        error_code, result_json, sync_result_json, accepted_at_ms";

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReceiptRow> {
    Ok(ReceiptRow {
        command_id: row.get(0)?,
        fingerprint: row.get(1)?,
        client_session_id: row.get(2)?,
        state: row.get(3)?,
        terminal_event_id: row.get(4)?,
        error_code: row.get(5)?,
        result_json: row.get(6)?,
        sync_result_json: row.get(7)?,
        accepted_at_ms: row.get(8)?,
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
         (command_id, fingerprint, client_session_id, state, terminal_event_id, \
          error_code, result_json, sync_result_json, accepted_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            row.command_id,
            row.fingerprint,
            row.client_session_id,
            row.state,
            row.terminal_event_id,
            row.error_code,
            row.result_json,
            row.sync_result_json,
            row.accepted_at_ms,
        ],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn update_state(
    conn: &Connection,
    command_id: &str,
    state: &str,
    terminal_event_id: Option<&str>,
    error_code: Option<&str>,
    result_json: Option<&str>,
    sync_result_json: Option<&str>,
) -> Result<usize, DbError> {
    let changed = conn.execute(
        "UPDATE command_receipts \
         SET state = ?2, terminal_event_id = ?3, error_code = ?4, \
             result_json = ?5, sync_result_json = ?6 \
         WHERE command_id = ?1",
        rusqlite::params![command_id, state, terminal_event_id, error_code, result_json, sync_result_json],
    )?;
    Ok(changed)
}

pub fn delete(conn: &Connection, command_id: &str) -> Result<(), DbError> {
    conn.execute("DELETE FROM command_receipts WHERE command_id = ?1", [command_id])?;
    Ok(())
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

pub fn list_unsettled(conn: &Connection, cutoff_ms: i64) -> Result<Vec<ReceiptRow>, DbError> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM command_receipts \
         WHERE state IN ('accepted', 'running') AND accepted_at_ms >= ?1 \
         ORDER BY accepted_at_ms ASC"
    ))?;
    let rows = stmt
        .query_map([cutoff_ms], map_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
