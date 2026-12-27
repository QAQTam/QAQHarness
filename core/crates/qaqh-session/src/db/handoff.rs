
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::sessions::NewSession;
use super::util::now_ms;

pub fn set_handoff_from(
    conn: &Connection,
    session_id: &str,
    from_session_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sessions SET handoff_from_session_id = ?2 WHERE session_id = ?1",
        params![session_id, from_session_id],
    )?;
    Ok(())
}

pub fn handoff_chain_root(conn: &Connection, session_id: &str) -> Result<String, DbError> {
    let mut current = session_id.to_string();
    for _ in 0..1024 {
        let parent: Option<String> = conn
            .query_row(
                "SELECT handoff_from_session_id FROM sessions WHERE session_id = ?1",
                [&current],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        match parent {
            Some(parent) => current = parent,
            None => return Ok(current),
        }
    }
    Err(DbError::Corrupt(format!(
        "handoff chain from {session_id} exceeds 1024 hops (cycle?)"
    )))
}

pub fn handoff_chain_head(conn: &Connection, root: &str) -> Result<String, DbError> {
    let mut current = root.to_string();
    for _ in 0..1024 {
        let child: Option<String> = conn
            .query_row(
                "SELECT session_id FROM sessions
                 WHERE handoff_from_session_id = ?1
                 ORDER BY created_at_ms DESC, session_id DESC LIMIT 1",
                [&current],
                |row| row.get(0),
            )
            .optional()?;
        match child {
            Some(child) => current = child,
            None => return Ok(current),
        }
    }
    Err(DbError::Corrupt(format!(
        "handoff chain from {root} exceeds 1024 hops (cycle?)"
    )))
}

pub fn session_handed_off(conn: &Connection, session_id: &str) -> Result<bool, DbError> {
    let sealed: Option<i64> = conn
        .query_row(
            "SELECT handoff_sealed_at_ms FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(sealed.is_some())
}

pub fn mark_handoff_sealed(conn: &mut Connection, session_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sessions SET handoff_sealed_at_ms = ?2 WHERE session_id = ?1",
        params![session_id, now_ms()],
    )?;
    Ok(())
}

pub struct HandoffSuccessorOutcome {
    pub advanced_member: Option<super::team::TeamMemberRow>,
}

pub fn create_handoff_successor(
    conn: &mut Connection,
    successor: &NewSession,
    from_session: &str,
    chain_root: &str,
) -> Result<Option<HandoffSuccessorOutcome>, DbError> {
    let tx = conn.transaction()?;
    if handoff_chain_head(&tx, chain_root)? != from_session {
        return Ok(None);
    }
    super::sessions::create_session(&tx, successor)?;
    set_handoff_from(&tx, &successor.session_id, from_session)?;
    if let Some((items, state)) = super::todos::load(&tx, from_session)?
        && !items.is_empty()
        && !state.archived
    {
        super::todos::save(&tx, &successor.session_id, &items, &state)?;
    }
    let advanced_member = if let Some(mut member) =
        super::team::member_by_head_session(&tx, from_session)?
    {
        super::team::member_advance_head(
            &tx,
            &member.team_id,
            &member.member_id,
            from_session,
            &successor.session_id,
            now_ms(),
        )
        .map_err(DbError::Corrupt)?;
        member.head_session_id = successor.session_id.clone();
        Some(member)
    } else {
        None
    };
    tx.commit()?;
    Ok(Some(HandoffSuccessorOutcome { advanced_member }))
}

pub fn sealed_handoff_sessions(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, handoff_sealed_at_ms FROM sessions
         WHERE handoff_sealed_at_ms IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

pub struct HandoffCallTrace {
    pub call_id: String,
    pub turn_id: String,
    pub args_json: Option<String>,
    pub output_text: Option<String>,
    pub status: String,
}

pub fn recent_handoff_calls(
    conn: &Connection,
    session_id: &str,
    limit: i64,
) -> rusqlite::Result<Vec<HandoffCallTrace>> {
    let mut stmt = conn.prepare(
        "SELECT call_id, turn_id, args_json, output_text, status FROM tool_calls
         WHERE session_id = ?1 AND tool_name = 'handoff' AND status IN ('succeeded', 'running')
         ORDER BY started_at_ms DESC, call_id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![session_id, limit], |row| {
        Ok(HandoffCallTrace {
            call_id: row.get(0)?,
            turn_id: row.get(1)?,
            args_json: row.get(2)?,
            output_text: row.get(3)?,
            status: row.get(4)?,
        })
    })?;
    rows.collect()
}
