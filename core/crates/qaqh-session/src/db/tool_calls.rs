
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::{now_ms, postcard_encode};
use qaqh_protocol::{CodeDeltaView, ToolArtifactView, ToolCallStatus, ToolEffectView, ToolFailureView, ToolMetricsView};

pub const TERMINAL_STATUSES: [&str; 4] = ["succeeded", "failed", "cancelled", "indeterminate"];

pub fn status_to_view(status: &str) -> Result<ToolCallStatus, DbError> {
    match status {
        "pending" => Ok(ToolCallStatus::Pending),
        "awaiting_interaction" => Ok(ToolCallStatus::AwaitingInteraction),
        "running" => Ok(ToolCallStatus::Running),
        "cancelling" => Ok(ToolCallStatus::Cancelling),
        "succeeded" => Ok(ToolCallStatus::Succeeded),
        "failed" => Ok(ToolCallStatus::Failed),
        "cancelled" => Ok(ToolCallStatus::Cancelled),
        "indeterminate" => Ok(ToolCallStatus::Indeterminate),
        other => Err(DbError::Corrupt(format!(
            "tool call status {other:?} outside frozen vocabulary"
        ))),
    }
}

#[derive(Debug, Clone)]
pub struct ToolCallUpsert {
    pub call_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub tool_name: String,
    pub args_json: Option<String>,
    pub status: &'static str,
}

pub fn extract_description_from_args_json(args_json: Option<&str>) -> Option<String> {
    let raw = args_json?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    let description = parsed.get("description")?.as_str()?.trim();
    if description.is_empty() {
        return None;
    }
    let truncated: String = description.chars().take(80).collect();
    Some(truncated)
}

pub fn upsert_tool_call(conn: &mut Connection, call: &ToolCallUpsert) -> rusqlite::Result<()> {
    let description = extract_description_from_args_json(call.args_json.as_deref());
    conn.execute(
        "INSERT INTO tool_calls (call_id, turn_id, session_id, tool_name, description, args_json, status, started_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(call_id) DO UPDATE SET
            turn_id = excluded.turn_id,
            description = COALESCE(excluded.description, description),
            args_json = COALESCE(excluded.args_json, args_json),
            status = excluded.status",
        params![
            call.call_id,
            call.turn_id,
            call.session_id,
            call.tool_name,
            description,
            call.args_json,
            call.status,
            now_ms(),
        ],
    )?;
    Ok(())
}

pub fn set_tool_call_status(
    conn: &mut Connection,
    call_id: &str,
    status: &'static str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE tool_calls SET status = ?2
         WHERE call_id = ?1 AND status NOT IN ('succeeded', 'failed', 'cancelled', 'indeterminate')",
        params![call_id, status],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ToolCallFinish {
    pub call_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub tool_name: String,
    pub args_json: Option<String>,

    pub status: &'static str,
    pub exec_session_id: Option<String>,
    pub interaction_id: Option<String>,
    pub output_text: Option<String>,
    pub output_content_id: Option<String>,
    pub output_truncated: bool,
    pub diff_text: Option<String>,
    pub code_delta: Option<CodeDeltaView>,
    pub metrics: Option<ToolMetricsView>,
    pub effects: Vec<ToolEffectView>,
    pub view: Option<ToolArtifactView>,
    pub failure: Option<ToolFailureView>,
}

pub fn finish_tool_call(conn: &mut Connection, finish: &ToolCallFinish) -> rusqlite::Result<()> {
    let code_delta_blob = finish
        .code_delta
        .as_ref()
        .map(|delta| postcard_encode("tool call", "code_delta", delta))
        .unwrap_or(rusqlite::types::Value::Null);
    let metrics_blob = finish
        .metrics
        .as_ref()
        .map(|metrics| postcard_encode("tool call", "metrics", metrics))
        .unwrap_or(rusqlite::types::Value::Null);
    let effects_blob = postcard_encode("tool call", "effects", &finish.effects);
    let view_blob = finish
        .view
        .as_ref()
        .map(|view| postcard_encode("tool call", "view", view))
        .unwrap_or(rusqlite::types::Value::Null);
    let failure_blob = finish
        .failure
        .as_ref()
        .map(|failure| postcard_encode("tool call", "failure", failure))
        .unwrap_or(rusqlite::types::Value::Null);
    let description = extract_description_from_args_json(finish.args_json.as_deref());
    conn.execute(
        "INSERT INTO tool_calls
            (call_id, session_id, turn_id, tool_name, description, args_json, status,
             exec_session_id, interaction_id, output_text, output_content_id, output_truncated,
             diff_text, code_delta_blob, metrics_blob, effects_blob, view_postcard, failure_postcard,
             started_at_ms, finished_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
         ON CONFLICT(call_id) DO UPDATE SET
            status = excluded.status,
            description = COALESCE(excluded.description, description),
            exec_session_id = excluded.exec_session_id,
            interaction_id = excluded.interaction_id,
            output_text = excluded.output_text,
            output_content_id = excluded.output_content_id,
            output_truncated = excluded.output_truncated,
            diff_text = excluded.diff_text,
            code_delta_blob = excluded.code_delta_blob,
            metrics_blob = excluded.metrics_blob,
            effects_blob = excluded.effects_blob,
            view_postcard = excluded.view_postcard,
            failure_postcard = excluded.failure_postcard,
            finished_at_ms = excluded.finished_at_ms",
        params![
            finish.call_id,
            finish.session_id,
            finish.turn_id,
            finish.tool_name,
            description,
            finish.args_json,
            finish.status,
            finish.exec_session_id,
            finish.interaction_id,
            finish.output_text,
            finish.output_content_id,
            i64::from(finish.output_truncated),
            finish.diff_text,
            code_delta_blob,
            metrics_blob,
            effects_blob,
            view_blob,
            failure_blob,
            now_ms(),
            now_ms(),
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ToolCallRow {
    pub call_id: String,
    pub turn_id: String,
    pub session_id: String,
    pub tool_name: String,
    pub description: Option<String>,
    pub status: String,
    pub args_json: Option<String>,
    pub output_text: Option<String>,
    pub output_content_id: Option<String>,
    pub output_truncated: bool,
    pub diff_text: Option<String>,
    pub code_delta: Option<CodeDeltaView>,
    pub metrics: Option<ToolMetricsView>,
    pub effects: Vec<ToolEffectView>,
    pub view: Option<ToolArtifactView>,
    pub failure: Option<ToolFailureView>,
    pub exec_session_id: Option<String>,
    pub interaction_id: Option<String>,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

const TOOL_CALL_COLUMNS: &str =
    "call_id, turn_id, session_id, tool_name, status, args_json, output_text, output_content_id, \
     output_truncated, diff_text, code_delta_blob, metrics_blob, effects_blob, view_postcard, \
     failure_postcard, exec_session_id, interaction_id, started_at_ms, finished_at_ms, description";

fn blob_field<T: serde::de::DeserializeOwned>(
    who: &str,
    label: &str,
    blob: Option<Vec<u8>>,
) -> rusqlite::Result<Option<T>> {
    super::util::postcard_decode::<T>(who, label, blob)
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Blob,
                Box::new(error),
            )
        })
}

fn map_tool_call_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ToolCallRow> {
    let call_id: String = row.get(0)?;
    let who = format!("tool call {call_id}");
    let code_delta = blob_field::<CodeDeltaView>(&who, "code_delta", row.get(10)?)?;
    let metrics = blob_field::<ToolMetricsView>(&who, "metrics", row.get(11)?)?;
    let effects = blob_field::<Vec<ToolEffectView>>(&who, "effects", row.get(12)?)?.unwrap_or_default();
    let view = blob_field::<ToolArtifactView>(&who, "view", row.get(13)?)?;
    let failure = blob_field::<ToolFailureView>(&who, "failure", row.get(14)?)?;
    Ok(ToolCallRow {
        call_id,
        turn_id: row.get(1)?,
        session_id: row.get(2)?,
        tool_name: row.get(3)?,
        status: row.get(4)?,
        args_json: row.get(5)?,
        output_text: row.get(6)?,
        output_content_id: row.get(7)?,
        output_truncated: row.get::<_, i64>(8)? != 0,
        diff_text: row.get(9)?,
        code_delta,
        metrics,
        effects,
        view,
        failure,
        exec_session_id: row.get(15)?,
        interaction_id: row.get(16)?,
        started_at_ms: row.get(17)?,
        finished_at_ms: row.get(18)?,
        description: row.get(19)?,
    })
}

pub fn tool_call_by_id(
    conn: &Connection,
    call_id: &str,
) -> rusqlite::Result<Option<ToolCallRow>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS}
         FROM tool_calls WHERE call_id = ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    stmt.query_row([call_id], map_tool_call_row).optional()
}

pub fn unfinished_tool_calls(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Vec<ToolCallRow>> {
    read_tool_calls_where(
        conn,
        session_id,
        "AND status NOT IN ('succeeded', 'failed', 'cancelled', 'indeterminate') ORDER BY started_at_ms ASC, rowid ASC",
    )
}

pub fn tool_calls_by_ids(
    conn: &Connection,
    session_id: &str,
    call_ids: &[String],
) -> rusqlite::Result<Vec<ToolCallRow>> {
    if call_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = Vec::with_capacity(call_ids.len());
    for chunk in call_ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT {TOOL_CALL_COLUMNS}
             FROM tool_calls
             WHERE session_id = ?1 AND call_id IN ({marks})
             ORDER BY started_at_ms ASC, rowid ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut binds: Vec<&dyn rusqlite::types::ToSql> = Vec::with_capacity(chunk.len() + 1);
        binds.push(&session_id);
        for id in chunk {
            binds.push(id);
        }
        let chunk_rows = stmt
            .query_map(rusqlite::params_from_iter(binds.iter()), map_tool_call_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.extend(chunk_rows);
    }
    rows.sort_by_key(|row| row.started_at_ms);
    Ok(rows)
}

pub fn recent_tool_calls(
    conn: &Connection,
    session_id: &str,
    limit: u32,
) -> rusqlite::Result<Vec<ToolCallRow>> {
    read_tool_calls_where(
        conn,
        session_id,
        &format!("ORDER BY started_at_ms DESC LIMIT {limit}"),
    )
}

pub fn tool_calls_for_turn(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> rusqlite::Result<Vec<ToolCallRow>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS}
         FROM tool_calls
         WHERE session_id = ?1 AND turn_id = ?2
         ORDER BY started_at_ms, rowid"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![session_id, turn_id], map_tool_call_row)?;
    rows.collect()
}

pub fn tool_calls_for_turns(
    conn: &Connection,
    session_id: &str,
    turn_ids: &[String],
) -> rusqlite::Result<Vec<ToolCallRow>> {
    let mut rows = Vec::new();
    for turn_id in turn_ids {
        rows.extend(tool_calls_for_turn(conn, session_id, turn_id)?);
    }
    Ok(rows)
}

fn read_tool_calls_where(
    conn: &Connection,
    session_id: &str,
    suffix: &str,
) -> rusqlite::Result<Vec<ToolCallRow>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS}
         FROM tool_calls WHERE session_id = ?1 {suffix}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([session_id], map_tool_call_row)?;
    rows.collect()
}

pub fn unfinished_tool_call_count(conn: &Connection) -> rusqlite::Result<usize> {
    conn.query_row(
        "SELECT COUNT(*) FROM tool_calls
         WHERE status NOT IN ('succeeded', 'failed', 'cancelled', 'indeterminate')",
        [],
        |row| row.get::<_, i64>(0).map(|count| count.max(0) as usize),
    )
}

pub fn calls_with_spawn_effects(conn: &Connection, session_id: &str) -> rusqlite::Result<Vec<ToolCallRow>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS}
         FROM tool_calls
         WHERE session_id = ?1 AND effects_blob IS NOT NULL
         ORDER BY started_at_ms"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([session_id], map_tool_call_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|row| {
            row.effects
                .iter()
                .any(|effect| matches!(effect, ToolEffectView::SubagentSpawned { .. }))
        })
        .collect())
}

pub fn all_calls_with_spawn_effects(conn: &Connection) -> rusqlite::Result<Vec<ToolCallRow>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS}
         FROM tool_calls
         WHERE effects_blob IS NOT NULL
         ORDER BY started_at_ms"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([], map_tool_call_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|row| {
            row.effects
                .iter()
                .any(|effect| matches!(effect, ToolEffectView::SubagentSpawned { .. }))
        })
        .collect())
}

pub fn recover_unfinished_tool_calls_tx(
    tx: &rusqlite::Transaction<'_>,
    failure: &ToolFailureView,
    now: i64,
) -> rusqlite::Result<usize> {
    let failure_blob = postcard_encode("tool call", "failure", failure);
    let changed = tx.execute(
        "UPDATE tool_calls
         SET status = 'failed', failure_postcard = ?1, finished_at_ms = ?2
         WHERE status NOT IN ('succeeded', 'failed', 'cancelled', 'indeterminate')",
        params![failure_blob, now],
    )?;
    Ok(changed)
}

pub fn has_unfinished_tool_calls(conn: &Connection, session_id: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM tool_calls
             WHERE session_id = ?1
               AND status NOT IN ('succeeded', 'failed', 'cancelled', 'indeterminate') LIMIT 1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn session_code_deltas(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Vec<CodeDeltaView>> {
    let mut stmt = conn.prepare(
        "SELECT call_id, code_delta_blob FROM tool_calls
         WHERE session_id = ?1 AND code_delta_blob IS NOT NULL
         ORDER BY started_at_ms ASC, rowid ASC",
    )?;
    let rows = stmt.query_map([session_id], |row| {
        let call_id: String = row.get(0)?;
        let who = format!("tool call {call_id}");
        blob_field::<CodeDeltaView>(&who, "code_delta", row.get(1)?)
    })?;
    let mut deltas = Vec::new();
    for row in rows {
        if let Some(delta) = row? {
            deltas.push(delta);
        }
    }
    Ok(deltas)
}
