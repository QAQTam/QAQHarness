//! handoff 工作链直查(ADR-0015 切片F / ADR-0016,自 `store.rs` 领域拆分)。

use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::sessions::NewSession;
use super::util::now_ms;

/// handoff fork 血缘:session.create 携带 `handoff_from` 时,与建行同事务写入。
pub fn set_handoff_from(
    conn: &mut Connection,
    session_id: &str,
    from_session_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sessions SET handoff_from_session_id = ?2 WHERE session_id = ?1",
        params![session_id, from_session_id],
    )?;
    Ok(())
}

/// 链上溯:沿 `handoff_from_session_id` 走到根。环 = 数据损坏,fail-closed。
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

/// 链下溯:最新后继会话(客户端可能多次 fork,取最近创建)。无后继 = 自身。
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

/// 会话是否已封箱(handoff 成功时内核写入)。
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

/// 封箱标记:handoff 成功的权威时刻写入(续跑引擎据此跳过死线)。
pub fn mark_handoff_sealed(conn: &mut Connection, session_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sessions SET handoff_sealed_at_ms = ?2 WHERE session_id = ?1",
        params![session_id, now_ms()],
    )?;
    Ok(())
}

/// ADR-0016 切片 1:内核 fork 的建行闸——链头必须仍停在 `from_session`(本次
/// 要 fork 的封箱会话)上才允许建后继。行创建、血缘写入与幂等闸在同一写锁
/// 闭包内,定时任务与兜底扫描撞车也只会开出一条后继。`false` = 闸关闭
/// (链头已前进 = 已有后继)。
pub fn create_handoff_successor(
    conn: &mut Connection,
    successor: &NewSession,
    from_session: &str,
    chain_root: &str,
) -> Result<bool, DbError> {
    if handoff_chain_head(conn, chain_root)? != from_session {
        return Ok(false);
    }
    super::sessions::create_session(conn, successor)?;
    set_handoff_from(conn, &successor.session_id, from_session)?;
    Ok(true)
}

/// ADR-0016 切片 3:全部封箱会话 `(session_id, sealed_at_ms)`——fork 兜底
/// 扫描的读面(「封箱超窗且链头未前进」的判定原料)。
pub fn sealed_handoff_sessions(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, handoff_sealed_at_ms FROM sessions
         WHERE handoff_sealed_at_ms IS NOT NULL",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// 最近已结算的 `handoff` 工具调用(新→旧,最多 `limit` 条)。同回合重复调用
/// 与首封都是 `status='succeeded'`,由调用方按 `args_json` 的 `handoff_doc` +
/// 可解析的封箱标记挑出真正封箱的那条。
pub struct HandoffCallTrace {
    pub call_id: String,
    pub turn_id: String,
    pub args_json: Option<String>,
    pub status: String,
}

pub fn recent_handoff_calls(
    conn: &Connection,
    session_id: &str,
    limit: i64,
) -> rusqlite::Result<Vec<HandoffCallTrace>> {
    let mut stmt = conn.prepare(
        "SELECT call_id, turn_id, args_json, status FROM tool_calls
         WHERE session_id = ?1 AND tool_name = 'handoff' AND status IN ('succeeded', 'running')
         ORDER BY started_at_ms DESC, call_id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![session_id, limit], |row| {
        Ok(HandoffCallTrace {
            call_id: row.get(0)?,
            turn_id: row.get(1)?,
            args_json: row.get(2)?,
            status: row.get(3)?,
        })
    })?;
    rows.collect()
}
