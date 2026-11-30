
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;

#[derive(Debug, Clone, Copy, Default)]
pub struct QuotaTotals {

    pub held: u64,

    pub committed: u64,

    pub held_count: u64,
}

pub fn used_totals(conn: &Connection, root_session_id: &str) -> Result<QuotaTotals, DbError> {
    let (held, committed, count): (i64, i64, i64) = conn.query_row(
        "SELECT \
           COALESCE(SUM(CASE WHEN state = 'held' THEN amount END), 0), \
           COALESCE(SUM(CASE WHEN state = 'committed' THEN amount END), 0), \
           COALESCE(SUM(CASE WHEN state = 'held' THEN 1 END), 0) \
         FROM quota_reservations WHERE root_session_id = ?1",
        [root_session_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(QuotaTotals {
        held: held.max(0) as u64,
        committed: committed.max(0) as u64,
        held_count: count.max(0) as u64,
    })
}

pub struct NewReservation<'a> {
    pub reservation_id: &'a str,
    pub root_session_id: &'a str,
    pub child_session_id: Option<&'a str>,
    pub kind: &'a str,
    pub amount: u64,
    pub canonical_key: &'a str,
    pub reserved_at_ms: i64,
}

pub fn insert_reserved(conn: &Connection, row: &NewReservation<'_>) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO quota_reservations \
         (reservation_id, root_session_id, child_session_id, kind, amount, \
          canonical_key, state, release_reason, reserved_at_ms, settled_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'held', NULL, ?7, NULL)",
        params![
            row.reservation_id,
            row.root_session_id,
            row.child_session_id,
            row.kind,
            row.amount as i64,
            row.canonical_key,
            row.reserved_at_ms,
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct StoredReservation {

    pub state: String,
    pub amount: u64,
}

pub fn get_reservation(
    conn: &Connection,
    reservation_id: &str,
) -> Result<Option<StoredReservation>, DbError> {
    Ok(conn
        .query_row(
            "SELECT state, amount FROM quota_reservations WHERE reservation_id = ?1",
            [reservation_id],
            |row| {
                Ok(StoredReservation {
                    state: row.get(0)?,
                    amount: row.get::<_, i64>(1)?.max(0) as u64,
                })
            },
        )
        .optional()?)
}

pub fn settle(
    conn: &Connection,
    reservation_id: &str,
    to_state: &str,
    release_reason: Option<&str>,
    settled_at_ms: i64,
) -> Result<usize, DbError> {
    let changed = conn.execute(
        "UPDATE quota_reservations \
         SET state = ?2, release_reason = ?3, settled_at_ms = ?4 \
         WHERE reservation_id = ?1 AND state = 'held'",
        params![reservation_id, to_state, release_reason, settled_at_ms],
    )?;
    Ok(changed)
}

pub fn stale_spawn_reservations(
    conn: &Connection,
    root_session_id: &str,
    canonical_children: &std::collections::HashSet<String>,
) -> Result<Vec<(String, String)>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT reservation_id, child_session_id FROM quota_reservations \
         WHERE root_session_id = ?1 AND state = 'held' AND kind = 'spawn' \
           AND child_session_id IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([root_session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(_, child)| !canonical_children.contains(child))
        .collect())
}
