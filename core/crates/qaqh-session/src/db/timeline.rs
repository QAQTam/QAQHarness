
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::now_ms;

pub fn block_kind_column(kind: &qaqh_protocol::BlockKind) -> &'static str {
    match kind {
        qaqh_protocol::BlockKind::User => "user",
        qaqh_protocol::BlockKind::Answer => "answer",
        qaqh_protocol::BlockKind::Reasoning => "reasoning",
        qaqh_protocol::BlockKind::ToolCall => "tool_call",
        qaqh_protocol::BlockKind::ToolResult => "tool_result",
        qaqh_protocol::BlockKind::System => "system",
    }
}

pub fn next_block_ord(conn: &Connection, session_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(ord), 0) + 1 FROM blocks WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )
}

#[derive(Debug, Clone)]
pub struct NewBlock {
    pub block_id: String,
    pub session_id: String,

    pub turn_id: Option<String>,

    pub kind: String,
    pub text: Option<String>,
    pub call_id: Option<String>,

    pub payload_json: String,
}

pub fn append_block(conn: &mut Connection, block: &NewBlock) -> rusqlite::Result<i64> {
    let ord = next_block_ord(conn, &block.session_id)?;
    conn.execute(
        "INSERT INTO blocks (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            block.block_id,
            block.session_id,
            block.turn_id,
            ord,
            block.kind,
            block.text,
            block.call_id,
            block.payload_json,
            now_ms(),
        ],
    )?;
    Ok(ord)
}

pub fn append_block_with_ord(
    conn: &mut Connection,
    block: &NewBlock,
    ord: i64,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO blocks (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            block.block_id,
            block.session_id,
            block.turn_id,
            ord,
            block.kind,
            block.text,
            block.call_id,
            block.payload_json,
            now_ms(),
        ],
    )?;
    Ok(ord)
}

pub fn read_transcript_page(
    conn: &Connection,
    session_id: &str,
    before_ord: Option<i64>,
    limit: u32,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare_cached(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND (?2 IS NULL OR ord < ?2)
         ORDER BY ord DESC
         LIMIT ?3",
    )?;
    let mut rows: Vec<BlockRow> = stmt
        .query_map(params![session_id, before_ord, limit], map_block_row)?
        .collect::<Result<_, _>>()?;
    rows.reverse();
    Ok(rows)
}

fn map_block_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BlockRow> {
    Ok(BlockRow {
        block_id: row.get(0)?,
        turn_id: row.get(1)?,
        ord: row.get(2)?,
        kind: row.get(3)?,
        text: row.get(4)?,
        call_id: row.get(5)?,
        payload_json: row.get(6)?,
        created_at_ms: row.get(7)?,
    })
}

pub fn read_transcript_for_turn(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND turn_id = ?2
         ORDER BY ord ASC",
    )?;
    let rows = stmt.query_map(params![session_id, turn_id], map_block_row)?;
    rows.collect()
}

pub fn read_transcript_from(
    conn: &Connection,
    session_id: &str,
    from_ord: i64,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND ord >= ?2
         ORDER BY ord ASC",
    )?;
    let rows = stmt.query_map(params![session_id, from_ord], map_block_row)?;
    rows.collect()
}

pub fn has_blocks_before(
    conn: &Connection,
    session_id: &str,
    before_ord: i64,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM blocks WHERE session_id = ?1 AND ord < ?2)",
        params![session_id, before_ord],
        |row| row.get::<_, i64>(0).map(|exists| exists != 0),
    )
}

pub fn min_block_ord(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(ord) FROM blocks WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
    )
}

pub fn min_turn_block_ord(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(ord) FROM blocks WHERE session_id = ?1 AND turn_id = ?2",
        params![session_id, turn_id],
        |row| row.get(0),
    )
}

pub fn latest_compaction_before(
    conn: &Connection,
    session_id: &str,
    before_ord: i64,
) -> rusqlite::Result<Option<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND ord < ?2 AND kind = 'compaction'
         ORDER BY ord DESC
         LIMIT 1",
    )?;
    let mut rows = stmt.query_map(params![session_id, before_ord], map_block_row)?;
    rows.next().transpose()
}

#[derive(Debug, Clone)]
pub struct BlockRow {
    pub block_id: String,

    pub turn_id: Option<String>,
    pub ord: i64,
    pub kind: String,
    pub text: Option<String>,
    pub call_id: Option<String>,
    pub payload_json: Option<String>,
    pub created_at_ms: i64,
}

pub fn truncate_from_turn(
    conn: &mut Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<(Vec<String>, u64), DbError> {
    let tx = conn.transaction()?;
    let Some(target_seq) = tx
        .query_row(
            "SELECT seq FROM turns WHERE turn_id = ?1 AND session_id = ?2",
            params![turn_id, session_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Err(DbError::TurnNotFound {
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
        });
    };
    if let Some(active) = super::turns::active_turn_id(&tx, session_id)? {
        return Err(DbError::TruncateConflict {
            session_id: session_id.to_string(),
            turn_id: active,
        });
    }

    let doomed = "(SELECT turn_id FROM turns WHERE session_id = ?1 AND seq >= ?2)";
    let removed: Vec<String> = tx
        .prepare(&format!(
            "SELECT turn_id FROM turns WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq"
        ))?
        .query_map(params![session_id, target_seq], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let cutoff: Option<i64> = tx.query_row(
        &format!("SELECT MIN(ord) FROM blocks WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
        |row| row.get(0),
    )?;

    let dangling = super::maintenance::collect_dangling_candidates(&tx, session_id, target_seq)?;
    tx.execute(
        &format!("DELETE FROM tool_calls WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        &format!("DELETE FROM interactions WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        &format!("DELETE FROM exec_sessions WHERE session_id = ?1 AND origin_turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        "DELETE FROM blocks WHERE session_id = ?1 AND (?2 IS NULL OR ord >= ?2)",
        params![session_id, cutoff],
    )?;
    tx.execute(
        "DELETE FROM turns WHERE session_id = ?1 AND seq >= ?2",
        params![session_id, target_seq],
    )?;

    super::maintenance::delete_orphan_session_contents(&tx, session_id, &dangling)?;
    tx.execute(
        "UPDATE sessions SET updated_at_ms = ?2, timeline_epoch = timeline_epoch + 1
         WHERE session_id = ?1",
        params![session_id, now_ms()],
    )?;
    let epoch = tx
        .query_row(
            "SELECT timeline_epoch FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get::<_, i64>(0).map(|epoch| epoch.max(0) as u64),
        )?;
    tx.commit()?;
    Ok((removed, epoch))
}

pub fn set_block_opaque_json(
    conn: &Connection,
    session_id: &str,
    block_id: &str,
    opaque_json: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE blocks SET text = ?3 WHERE session_id = ?1 AND block_id = ?2",
        params![session_id, block_id, opaque_json],
    )
}

pub fn load_session_opaque_json(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, text
         FROM blocks
         WHERE session_id = ?1 AND text IS NOT NULL
         ORDER BY ord ASC",
    )?;
    let rows = stmt.query_map([session_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect()
}
