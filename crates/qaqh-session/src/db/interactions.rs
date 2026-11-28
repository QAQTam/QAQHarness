//! interactions 领域直查(v4.10 P5-1 自 `store.rs` 领域拆分):审批/Ask 交互行。
//!
//! `payload_json` 存 `qaqh_ringing_v3::InteractionView` serde,
//! `decision_json` 存 `qaqh_ringing_v3::InteractionResolution` serde;
//! status:'pending' → 'resolved'|'expired'|'cancelled'。

use rusqlite::{Connection, params};

use super::util::now_ms;
use qaqh_ringing_v3::InteractionView;

#[derive(Debug, Clone)]
pub struct NewInteraction {
    pub interaction_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub call_id: Option<String>,
    /// `InteractionKind` 的 snake_case 查询列('permission'/'ask')。
    pub kind: String,
    /// `InteractionView` serde 形式。
    pub payload_json: String,
}

pub fn create_interaction(
    conn: &mut Connection,
    interaction: &NewInteraction,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO interactions (interaction_id, session_id, turn_id, call_id, kind, payload_json, status, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)",
        params![
            interaction.interaction_id,
            interaction.session_id,
            interaction.turn_id,
            interaction.call_id,
            interaction.kind,
            interaction.payload_json,
            now_ms(),
        ],
    )?;
    Ok(())
}

/// 统一应答入口:只有 pending 状态允许更新,返回是否真的发生了状态迁移。
pub fn resolve_interaction(
    conn: &mut Connection,
    interaction_id: &str,
    status: &str,
    decision_json: &str,
) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE interactions
         SET status = ?2, decision_json = ?3, resolved_at_ms = ?4
         WHERE interaction_id = ?1 AND status = 'pending'",
        params![interaction_id, status, decision_json, now_ms()],
    )?;
    Ok(changed > 0)
}

pub fn pending_interactions(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Vec<InteractionRow>> {
    let mut stmt = conn.prepare(
        "SELECT interaction_id, turn_id, call_id, kind, payload_json, status, decision_json, created_at_ms, resolved_at_ms
         FROM interactions
         WHERE session_id = ?1 AND status = 'pending'
         ORDER BY created_at_ms",
    )?;
    rows_from(stmt.query_map([session_id], map_interaction)?)
}

pub fn recent_interactions(
    conn: &Connection,
    session_id: &str,
    limit: u32,
) -> rusqlite::Result<Vec<InteractionRow>> {
    let mut stmt = conn.prepare(
        "SELECT interaction_id, turn_id, call_id, kind, payload_json, status, decision_json, created_at_ms, resolved_at_ms
         FROM interactions
         WHERE session_id = ?1
         ORDER BY created_at_ms DESC
         LIMIT ?2",
    )?;
    rows_from(stmt.query_map(params![session_id, limit], map_interaction)?)
}

fn map_interaction(row: &rusqlite::Row<'_>) -> rusqlite::Result<InteractionRow> {
    Ok(InteractionRow {
        interaction_id: row.get(0)?,
        turn_id: row.get(1)?,
        call_id: row.get(2)?,
        kind: row.get(3)?,
        payload_json: row.get(4)?,
        status: row.get(5)?,
        decision_json: row.get(6)?,
        created_at_ms: row.get(7)?,
        resolved_at_ms: row.get(8)?,
    })
}

fn rows_from<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> rusqlite::Result<Vec<T>> {
    rows.collect()
}

#[derive(Debug, Clone)]
pub struct InteractionRow {
    pub interaction_id: String,
    pub turn_id: Option<String>,
    pub call_id: Option<String>,
    pub kind: String,
    pub payload_json: String,
    pub status: String,
    pub decision_json: Option<String>,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
}

impl InteractionRow {
    /// payload_json → V3 视图(坏数据 fail-closed)。
    pub fn view(&self) -> Result<InteractionView, super::DbError> {
        serde_json::from_str(&self.payload_json).map_err(|error| {
            super::DbError::Corrupt(format!(
                "interaction {}: payload: {error}",
                self.interaction_id
            ))
        })
    }
}
