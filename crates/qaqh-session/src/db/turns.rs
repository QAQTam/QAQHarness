
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::{now_ms, postcard_decode, postcard_encode};
use qaqh_core_vocab::{TurnTerminal, UsageInfo};
use rusqlite::types::Value as SqlValue;

fn terminal_columns(terminal: &TurnTerminal) -> (&'static str, Option<&str>, Option<&str>) {
    match terminal {
        TurnTerminal::Completed => ("completed", None, None),
        TurnTerminal::Failed { code, message } => ("failed", Some(code), Some(message)),
        TurnTerminal::Cancelled { code } => ("cancelled", Some(code), None),
        TurnTerminal::Interrupted { code } => ("interrupted", Some(code), None),
    }
}

fn terminal_from_columns(
    who: &str,
    terminal: &str,
    error_code: Option<String>,
    error_message: Option<String>,
) -> Result<TurnTerminal, DbError> {
    match terminal {
        "completed" => Ok(TurnTerminal::Completed),
        "failed" => {
            let code = error_code.ok_or_else(|| {
                DbError::Corrupt(format!("{who}: failed turn without error_code"))
            })?;
            let message = error_message.ok_or_else(|| {
                DbError::Corrupt(format!("{who}: failed turn without error_message"))
            })?;
            Ok(TurnTerminal::Failed { code, message })
        }
        "cancelled" => Ok(TurnTerminal::Cancelled {
            code: error_code.unwrap_or_else(|| "cancelled".to_string()),
        }),
        "interrupted" => Ok(TurnTerminal::Interrupted {
            code: error_code.unwrap_or_else(|| "interrupted".to_string()),
        }),
        other => Err(DbError::Corrupt(format!(
            "{who}: unknown terminal {other:?}"
        ))),
    }
}

pub fn start_turn(
    conn: &mut Connection,
    turn_id: &str,
    session_id: &str,
    input_id: Option<&str>,
) -> rusqlite::Result<()> {
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM turns WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO turns (turn_id, session_id, seq, input_id, phase, terminal, started_at_ms)
         VALUES (?1, ?2, ?3, ?4, 'running', NULL, ?5)",
        params![turn_id, session_id, seq, input_id, now_ms()],
    )?;
    Ok(())
}

pub fn active_turn_id(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT turn_id FROM turns WHERE session_id = ?1 AND terminal IS NULL
         ORDER BY seq DESC LIMIT 1",
        [session_id],
        |row| row.get(0),
    )
    .optional()
}

pub fn active_turn_phase(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT phase FROM turns WHERE session_id = ?1 AND terminal IS NULL
         ORDER BY seq DESC LIMIT 1",
        [session_id],
        |row| row.get(0),
    )
    .optional()
}

pub fn set_turn_phase(conn: &mut Connection, turn_id: &str, phase: &str) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE turns SET phase = ?2 WHERE turn_id = ?1 AND terminal IS NULL AND phase != ?2",
        params![turn_id, phase],
    )?;
    Ok(changed > 0)
}

pub fn finish_turn(
    conn: &mut Connection,
    turn_id: &str,
    terminal: &TurnTerminal,
    usage: Option<&UsageInfo>,
) -> rusqlite::Result<()> {
    let (terminal_text, error_code, error_message) = terminal_columns(terminal);
    let usage_blob: SqlValue = usage
        .map(|usage| postcard_encode("turn", "usage", usage))
        .unwrap_or(SqlValue::Null);
    conn.execute(
        "UPDATE turns SET terminal = ?2, error_code = ?3, error_message = ?4,
                usage_blob = ?5, finished_at_ms = ?6, phase = NULL
         WHERE turn_id = ?1",
        params![
            turn_id,
            terminal_text,
            error_code,
            error_message,
            usage_blob,
            now_ms()
        ],
    )?;
    Ok(())
}

pub fn turn_outcome_and_elapsed(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<Option<(TurnTerminal, Option<UsageInfo>, i64)>, DbError> {
    let row: Option<(Option<String>, Option<String>, Option<String>, Option<Vec<u8>>, i64, Option<i64>)> =
        conn.query_row(
            "SELECT terminal, error_code, error_message, usage_blob, started_at_ms, finished_at_ms
             FROM turns WHERE session_id = ?1 AND turn_id = ?2",
            params![session_id, turn_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((terminal_text, error_code, error_message, usage_blob, started, finished)) = row
    else {
        return Ok(None);
    };
    let Some(terminal_text) = terminal_text else {
        return Ok(None);
    };
    let who = format!("turn {turn_id}");
    let terminal = terminal_from_columns(&who, &terminal_text, error_code, error_message)?;
    let usage = postcard_decode::<UsageInfo>(&who, "usage", usage_blob)?;
    let elapsed = finished.unwrap_or_else(now_ms).saturating_sub(started).max(0);
    Ok(Some((terminal, usage, elapsed)))
}

pub fn turn_tool_count(conn: &Connection, turn_id: &str) -> Result<i64, DbError> {
    conn.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE turn_id = ?1",
        [turn_id],
        |row| row.get(0),
    )
    .map_err(DbError::from)
}

pub fn last_turn_terminal(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<(String, TurnTerminal)>, DbError> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT turn_id, terminal, error_code, error_message FROM turns
             WHERE session_id = ?1 AND terminal IS NOT NULL
             ORDER BY seq DESC LIMIT 1",
            [session_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            },
        )
        .optional()?;
    let Some((turn_id, Some(terminal_text), error_code, error_message)) = row else {
        return Ok(None);
    };
    let who = format!("session {session_id} last turn");
    terminal_from_columns(&who, &terminal_text, error_code, error_message)
        .map(|terminal| Some((turn_id, terminal)))
}
