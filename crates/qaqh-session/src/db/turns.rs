//! turns 领域直查(v4.10 P5-1 自 `store.rs` 领域拆分):回合开闭、phase 迁移
//! 与强类型终态(`terminal`/`error_code`/`error_message`/`usage_blob`)。
//!
//! 终态一旦落库不可回退;`terminal IS NULL` 即活跃回合。

use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::{now_ms, postcard_decode, postcard_encode};
use qaqh_core_vocab::{TurnTerminal, UsageInfo};
use rusqlite::types::Value as SqlValue;

/// `TurnTerminal` → 业务列 `(terminal, error_code, error_message)`。
fn terminal_columns(terminal: &TurnTerminal) -> (&'static str, Option<&str>, Option<&str>) {
    match terminal {
        TurnTerminal::Completed => ("completed", None, None),
        TurnTerminal::Failed { code, message } => ("failed", Some(code), Some(message)),
        TurnTerminal::Cancelled { code } => ("cancelled", Some(code), None),
        TurnTerminal::Interrupted { code } => ("interrupted", Some(code), None),
    }
}

/// 业务列 → `TurnTerminal`(终态行缺 error_code 按损坏处理,fail-closed)。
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

/// 当前活跃回合:工具落库时的回合归属来源(owner 决定业务顺序,数据库是事实)。
pub fn active_turn_id(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT turn_id FROM turns WHERE session_id = ?1 AND terminal IS NULL
         ORDER BY seq DESC LIMIT 1",
        [session_id],
        |row| row.get(0),
    )
    .optional()
}

/// 当前活跃回合的非终态 phase('running' | 'waiting_user' | 'cancelling')。
pub fn active_turn_phase(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT phase FROM turns WHERE session_id = ?1 AND terminal IS NULL
         ORDER BY seq DESC LIMIT 1",
        [session_id],
        |row| row.get(0),
    )
    .optional()
}

/// 回合非终态 phase 迁移(owner 定序);终态由 finish_turn 清空。
pub fn set_turn_phase(conn: &mut Connection, turn_id: &str, phase: &str) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE turns SET phase = ?2 WHERE turn_id = ?1 AND terminal IS NULL AND phase != ?2",
        params![turn_id, phase],
    )?;
    Ok(changed > 0)
}

/// 回合终态强类型落库(ADR-0015:goal 记账与子代理终态判定的权威事实)。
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

/// ADR-0015:goal 记账读回合权威事实——终态 + 用量 + 回合墙钟时长(ms)。
/// 回合不存在或未终态返回 `None`。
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

/// ADR-0015:回合内工具调用数(空回复审计的「无工具活动」判据)。
pub fn turn_tool_count(conn: &Connection, turn_id: &str) -> Result<i64, DbError> {
    conn.query_row(
        "SELECT COUNT(*) FROM tool_calls WHERE turn_id = ?1",
        [turn_id],
        |row| row.get(0),
    )
    .map_err(DbError::from)
}

/// 子代理终态判定:读子会话最新回合的终态权威(ADR-0018)。仍在跑/从未开回合
/// → None(运行中,不是终态);有终态 → (turn_id, 终态)——turn_id 供答复文本
/// 回读(listing / wait_agent 的 outcome 面)。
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
