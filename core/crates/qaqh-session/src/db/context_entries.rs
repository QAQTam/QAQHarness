use std::collections::HashMap;

use qaqh_tool_core::model::{ContentPart, Message, Role};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::DbError;
use super::contents::{bare_content_id, get_session_content};
use super::util::now_ms;

pub const REF_KIND_GENERAL: i64 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextEntryKind {
    Message,
    Compaction,
}

impl ContextEntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Compaction => "compaction",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, DbError> {
        match raw {
            "message" => Ok(Self::Message),
            "compaction" => Ok(Self::Compaction),
            other => Err(DbError::Corrupt(format!(
                "unknown context_entries kind: {other:?}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionEntry {
    pub covers_through_seq: i64,
    pub blocks_compacted: u64,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub struct ContentRefLink {
    /// `-1` for general blob ownership (images/attachments), `>= 0` for externalized
    /// `ContentPart::ToolResult.result.text` at `message.parts[part_index]`.
    pub part_index: i64,
    pub content_id: String,
}

impl ContentRefLink {
    pub fn general(content_id: impl Into<String>) -> Self {
        Self {
            part_index: REF_KIND_GENERAL,
            content_id: bare_content_id(&content_id.into()).to_string(),
        }
    }

    pub fn tool_result_text(part_index: usize, content_id: impl Into<String>) -> Self {
        Self {
            part_index: part_index as i64,
            content_id: bare_content_id(&content_id.into()).to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewContextEntry {
    pub entry_id: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub kind: ContextEntryKind,
    pub payload_json: String,
    pub content_refs: Vec<ContentRefLink>,
}

#[derive(Debug, Clone)]
pub struct ActiveContext {
    pub compaction: Option<(i64, CompactionEntry)>,
    pub messages: Vec<Message>,
}

pub fn next_seq(conn: &Connection, session_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM context_entries WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )
}

pub fn append_entry(conn: &Connection, entry: &NewContextEntry) -> Result<i64, DbError> {
    let seq = next_seq(conn, &entry.session_id)?;
    conn.execute(
        "INSERT INTO context_entries (entry_id, session_id, turn_id, seq, kind, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            entry.entry_id,
            entry.session_id,
            entry.turn_id,
            seq,
            entry.kind.as_str(),
            entry.payload_json,
            now_ms(),
        ],
    )?;
    for link in &entry.content_refs {
        conn.execute(
            "INSERT OR IGNORE INTO context_content_refs (session_id, entry_id, part_index, content_id)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                entry.session_id,
                entry.entry_id,
                link.part_index,
                bare_content_id(&link.content_id),
            ],
        )?;
    }
    Ok(seq)
}

pub fn append_message(
    conn: &Connection,
    session_id: &str,
    turn_id: Option<&str>,
    entry_id: &str,
    message: &Message,
    content_refs: Vec<ContentRefLink>,
) -> Result<i64, DbError> {
    let payload_json = serde_json::to_string(message)
        .map_err(|error| DbError::Corrupt(format!("context message {entry_id}: {error}")))?;
    append_entry(
        conn,
        &NewContextEntry {
            entry_id: entry_id.to_string(),
            session_id: session_id.to_string(),
            turn_id: turn_id.map(str::to_string),
            kind: ContextEntryKind::Message,
            payload_json,
            content_refs,
        },
    )
}

pub fn append_compaction(
    conn: &Connection,
    session_id: &str,
    entry_id: &str,
    compaction: &CompactionEntry,
) -> Result<i64, DbError> {
    let payload_json = serde_json::to_string(compaction)
        .map_err(|error| DbError::Corrupt(format!("compaction {entry_id}: {error}")))?;
    append_entry(
        conn,
        &NewContextEntry {
            entry_id: entry_id.to_string(),
            session_id: session_id.to_string(),
            turn_id: None,
            kind: ContextEntryKind::Compaction,
            payload_json,
            content_refs: Vec::new(),
        },
    )
}

#[derive(Debug, Clone)]
pub struct CompactionPrefix {
    pub covers_through_seq: i64,
    pub blocks_compacted: u64,
    pub messages: Vec<Message>,
}

/// Messages strictly before the latest user message, above the current watermark.
/// The latest user message stays in the active context as the uncompacted tail.
pub fn prefix_before_latest_user(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<CompactionPrefix>, DbError> {
    let watermark = latest_compaction(conn, session_id)?
        .map(|(_, _, entry)| entry.covers_through_seq)
        .unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT seq, entry_id, payload_json
         FROM context_entries
         WHERE session_id = ?1 AND seq > ?2 AND kind = 'message'
         ORDER BY seq ASC",
    )?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map(params![session_id, watermark], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.len() < 2 {
        return Ok(None);
    }
    let mut loaded = Vec::with_capacity(rows.len());
    for (seq, entry_id, payload_json) in rows {
        let message: Message = serde_json::from_str(&payload_json)
            .map_err(|error| DbError::Corrupt(format!("context entry {entry_id}: {error}")))?;
        loaded.push((seq, message));
    }
    if loaded.last().is_none_or(|(_, message)| message.role != Role::User) {
        return Ok(None);
    }
    loaded.pop();
    let Some((covers_through_seq, _)) = loaded.last() else {
        return Ok(None);
    };
    let blocks_compacted = u64::try_from(loaded.len()).unwrap_or(u64::MAX);
    Ok(Some(CompactionPrefix {
        covers_through_seq: *covers_through_seq,
        blocks_compacted,
        messages: loaded.into_iter().map(|(_, message)| message).collect(),
    }))
}

pub fn latest_compaction(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<(i64, i64, CompactionEntry)>, DbError> {
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT seq, created_at_ms, payload_json
             FROM context_entries
             WHERE session_id = ?1 AND kind = 'compaction'
             ORDER BY seq DESC
             LIMIT 1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((seq, created_at_ms, payload_json)) = row else {
        return Ok(None);
    };
    let entry: CompactionEntry = serde_json::from_str(&payload_json)
        .map_err(|error| DbError::Corrupt(format!("compaction seq {seq}: {error}")))?;
    Ok(Some((seq, created_at_ms, entry)))
}

pub fn load_active_context(conn: &Connection, session_id: &str) -> Result<ActiveContext, DbError> {
    let compaction = latest_compaction(conn, session_id)?;
    let watermark = compaction
        .as_ref()
        .map(|(_, _, entry)| entry.covers_through_seq)
        .unwrap_or(0);
    let mut stmt = conn.prepare(
        "SELECT entry_id, payload_json
         FROM context_entries
         WHERE session_id = ?1 AND seq > ?2 AND kind = 'message'
         ORDER BY seq ASC",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![session_id, watermark], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut ref_stmt = conn.prepare_cached(
        "SELECT part_index, content_id
         FROM context_content_refs
         WHERE session_id = ?1 AND entry_id = ?2 AND part_index >= 0
         ORDER BY part_index ASC",
    )?;
    let mut messages = Vec::with_capacity(rows.len());
    for (entry_id, payload_json) in rows {
        let mut message: Message = serde_json::from_str(&payload_json)
            .map_err(|error| DbError::Corrupt(format!("context entry {entry_id}: {error}")))?;
        let external_refs: Vec<(i64, String)> = ref_stmt
            .query_map(params![session_id, entry_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (part_index, content_id) in external_refs {
            let idx = usize::try_from(part_index).map_err(|_| {
                DbError::Corrupt(format!("context entry {entry_id}: negative part index {part_index}"))
            })?;
            let Some((_, bytes, _)) = get_session_content(conn, session_id, &content_id)? else {
                return Err(DbError::Corrupt(format!(
                    "context entry {entry_id}: missing externalized content {content_id}"
                )));
            };
            let text = String::from_utf8(bytes).map_err(|error| {
                DbError::Corrupt(format!(
                    "context entry {entry_id}: content {content_id} is not UTF-8: {error}"
                ))
            })?;
            match message.parts.get_mut(idx) {
                Some(ContentPart::ToolResult { result, .. }) => {
                    result.text = text;
                }
                other => {
                    return Err(DbError::Corrupt(format!(
                        "context entry {entry_id}: external ref part {idx} is not ToolResult ({other:?})"
                    )));
                }
            }
        }
        messages.push(message);
    }
    Ok(ActiveContext {
        compaction: compaction.map(|(seq, _, entry)| (seq, entry)),
        messages,
    })
}

pub fn delete_from_turn_cutoff(
    tx: &Transaction<'_>,
    session_id: &str,
    doomed_turn_ids_sql: &str,
    target_seq: i64,
) -> Result<Vec<String>, DbError> {
    let cutoff: Option<i64> = tx.query_row(
        &format!(
            "SELECT MIN(seq) FROM context_entries
             WHERE session_id = ?1 AND turn_id IN {doomed_turn_ids_sql}"
        ),
        params![session_id, target_seq],
        |row| row.get(0),
    )?;
    let Some(cutoff) = cutoff else {
        return Ok(Vec::new());
    };
    let mut stmt = tx.prepare(
        "SELECT DISTINCT r.content_id
         FROM context_content_refs r
         JOIN context_entries e ON e.session_id = r.session_id AND e.entry_id = r.entry_id
         WHERE r.session_id = ?1 AND e.seq >= ?2",
    )?;
    let refs: Vec<String> = stmt
        .query_map(params![session_id, cutoff], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    tx.execute(
        "DELETE FROM context_entries WHERE session_id = ?1 AND seq >= ?2",
        params![session_id, cutoff],
    )?;
    Ok(refs)
}

pub fn fork_prefix(
    conn: &Connection,
    parent_session_id: &str,
    child_session_id: &str,
    turn_map: &HashMap<String, String>,
    call_map: &HashMap<String, String>,
) -> Result<Vec<String>, DbError> {
    struct Row {
        entry_id: String,
        turn_id: Option<String>,
        seq: i64,
        kind: String,
        payload_json: String,
        created_at_ms: i64,
    }
    let mut stmt = conn.prepare(
        "SELECT entry_id, turn_id, seq, kind, payload_json, created_at_ms
         FROM context_entries
         WHERE session_id = ?1
         ORDER BY seq ASC",
    )?;
    let rows: Vec<Row> = stmt
        .query_map([parent_session_id], |row| {
            Ok(Row {
                entry_id: row.get(0)?,
                turn_id: row.get(1)?,
                seq: row.get(2)?,
                kind: row.get(3)?,
                payload_json: row.get(4)?,
                created_at_ms: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut ref_stmt = conn.prepare_cached(
        "SELECT part_index, content_id
         FROM context_content_refs
         WHERE session_id = ?1 AND entry_id = ?2",
    )?;
    let mut seq_map: HashMap<i64, i64> = HashMap::new();
    let mut max_prefix_seq = 0i64;
    for row in &rows {
        if row
            .turn_id
            .as_deref()
            .is_some_and(|tid| turn_map.contains_key(tid))
        {
            max_prefix_seq = max_prefix_seq.max(row.seq);
        }
    }
    let mut copied_refs: Vec<String> = Vec::new();
    let mut next = 0i64;
    for row in rows {
        let kind = ContextEntryKind::parse(&row.kind)?;
        let (new_turn_id, payload_json) = match kind {
            ContextEntryKind::Message => {
                let Some(old_turn) = row.turn_id.as_deref() else {
                    continue;
                };
                let Some(new_turn) = turn_map.get(old_turn) else {
                    continue;
                };
                let mut message: Message = serde_json::from_str(&row.payload_json).map_err(|e| {
                    DbError::Corrupt(format!("fork context entry {}: {e}", row.entry_id))
                })?;
                remap_message_call_ids(&row.entry_id, &mut message, call_map)?;
                let json = serde_json::to_string(&message).map_err(|e| {
                    DbError::Corrupt(format!("fork context serialize {}: {e}", row.entry_id))
                })?;
                (Some(new_turn.clone()), json)
            }
            ContextEntryKind::Compaction => {
                if row.seq > max_prefix_seq {
                    continue;
                }
                let mut compaction: CompactionEntry = serde_json::from_str(&row.payload_json)
                    .map_err(|e| {
                        DbError::Corrupt(format!("fork compaction {}: {e}", row.entry_id))
                    })?;
                compaction.covers_through_seq = seq_map
                    .iter()
                    .filter(|(old_seq, _)| **old_seq <= compaction.covers_through_seq)
                    .map(|(_, new_seq)| *new_seq)
                    .max()
                    .unwrap_or(0);
                let json = serde_json::to_string(&compaction).map_err(|e| {
                    DbError::Corrupt(format!("fork compaction serialize {}: {e}", row.entry_id))
                })?;
                (None, json)
            }
        };
        next += 1;
        let new_entry_id = format!("ctx_{}", ulid::Ulid::generate());
        seq_map.insert(row.seq, next);
        conn.execute(
            "INSERT INTO context_entries (entry_id, session_id, turn_id, seq, kind, payload_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                new_entry_id,
                child_session_id,
                new_turn_id,
                next,
                kind.as_str(),
                payload_json,
                row.created_at_ms,
            ],
        )?;
        let links: Vec<(i64, String)> = ref_stmt
            .query_map(params![parent_session_id, row.entry_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (part_index, content_id) in links {
            conn.execute(
                "INSERT OR IGNORE INTO context_content_refs (session_id, entry_id, part_index, content_id)
                 VALUES (?1, ?2, ?3, ?4)",
                params![child_session_id, new_entry_id, part_index, content_id],
            )?;
            copied_refs.push(content_id);
        }
    }
    Ok(copied_refs)
}

fn remap_message_call_ids(
    entry_id: &str,
    message: &mut Message,
    call_map: &HashMap<String, String>,
) -> Result<(), DbError> {
    for part in &mut message.parts {
        match part {
            ContentPart::ToolCall(call) => {
                if let Some(old_id) = call.id.as_deref() {
                    let mapped = call_map.get(old_id).cloned().ok_or_else(|| {
                        DbError::Corrupt(format!(
                            "fork context {entry_id}: call {old_id} outside prefix"
                        ))
                    })?;
                    call.id = Some(mapped);
                }
            }
            ContentPart::NativeToolCall(call) => {
                let mapped = call_map.get(&call.call_id).cloned().ok_or_else(|| {
                    DbError::Corrupt(format!(
                        "fork context {entry_id}: native call {} outside prefix",
                        call.call_id
                    ))
                })?;
                call.call_id = mapped;
            }
            ContentPart::ToolResult { tool_use_id, .. } => {
                let mapped = call_map.get(tool_use_id.as_str()).cloned().ok_or_else(|| {
                    DbError::Corrupt(format!(
                        "fork context {entry_id}: tool result {tool_use_id} outside prefix"
                    ))
                })?;
                *tool_use_id = mapped;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::db::{self as db_store, Db};
    use qaqh_tool_core::ToolOutputPayload;
    use qaqh_tool_core::model::Role;

    fn open_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        (dir, db)
    }

    fn seed_session(conn: &mut Connection, sid: &str) {
        db_store::sessions::create_session(
            conn,
            &db_store::sessions::NewSession {
                session_id: sid.into(),
                parent_session_id: None,
                title: "ctx".into(),
                title_source: Some("user".into()),
                cwd: None,
                model: None,
                tool_mode: None,
                model_selection: None,
                custom_tools: None,
                frozen_annotation: None,
                ephemeral: false,
                backend_kind: "native".into(),
                acp_agent_id: None,
            },
        )
        .expect("session");
    }

    #[test]
    fn compaction_watermark_filters_older_messages() {
        let (_dir, db) = open_db();
        let active = db
            .write_blocking(|conn| {
                seed_session(conn, "s1");
                db_store::turns::start_turn(conn, "t1", "s1", None)?;
                let s1 = append_message(conn, "s1", Some("t1"), "e1", &Message::user("old1"), vec![])?;
                let s2 = append_message(
                    conn,
                    "s1",
                    Some("t1"),
                    "e2",
                    &Message::assistant("old2"),
                    vec![],
                )?;
                assert_eq!((s1, s2), (1, 2));
                append_compaction(
                    conn,
                    "s1",
                    "c1",
                    &CompactionEntry {
                        covers_through_seq: 2,
                        blocks_compacted: 2,
                        summary: "compacted old1+old2".into(),
                    },
                )?;
                db_store::turns::start_turn(conn, "t2", "s1", None)?;
                append_message(conn, "s1", Some("t2"), "e3", &Message::user("fresh"), vec![])?;
                load_active_context(conn, "s1")
            })
            .expect("load active");
        let (_, comp) = active.compaction.expect("compaction");
        assert_eq!(comp.covers_through_seq, 2);
        assert_eq!(comp.summary, "compacted old1+old2");
        assert_eq!(active.messages.len(), 1);
        assert_eq!(active.messages[0].text_content(), "fresh");
    }

    #[test]
    fn externalized_tool_result_hydrates_and_fails_closed_when_missing() {
        let (_dir, db) = open_db();
        let full = "payload-line-".repeat(3000);
        let hash = qaqh_config_schema::sha256_hex(full.as_bytes());
        let expected = full.clone();
        let hash_for_del = hash.clone();
        let active = db
            .write_blocking(move |conn| {
                seed_session(conn, "s-ext");
                db_store::turns::start_turn(conn, "t1", "s-ext", None)?;
                db_store::put_session_content(
                    conn,
                    "s-ext",
                    &hash,
                    "text/plain; charset=utf-8",
                    expected.as_bytes(),
                    false,
                )?;
                let msg = Message::new(
                    Role::Tool,
                    vec![ContentPart::ToolResult {
                        tool_use_id: "call-1".into(),
                        name: None,
                        result: ToolOutputPayload::ok(""),
                    }],
                );
                append_message(
                    conn,
                    "s-ext",
                    Some("t1"),
                    "e-tool",
                    &msg,
                    vec![ContentRefLink::tool_result_text(0, hash)],
                )?;
                load_active_context(conn, "s-ext")
            })
            .expect("hydrate");
        assert_eq!(active.messages[0].text_content(), full);

        let err = db
            .write_blocking(move |conn| {
                conn.execute(
                    "DELETE FROM session_contents WHERE session_id = 's-ext' AND content_id = ?1",
                    [hash_for_del],
                )?;
                load_active_context(conn, "s-ext")
            })
            .expect_err("missing blob must fail closed");
        assert!(matches!(err, DbError::Corrupt(_)));
    }

    #[test]
    fn truncate_and_gc_clean_context_entries_and_orphans() {
        let (_dir, db) = open_db();
        let blob_keep = "keep-me".repeat(100);
        let blob_drop = "drop-me".repeat(100);
        let h_keep = qaqh_config_schema::sha256_hex(blob_keep.as_bytes());
        let h_drop = qaqh_config_schema::sha256_hex(blob_drop.as_bytes());
        let (hk, hd) = (h_keep.clone(), h_drop.clone());
        db.write_blocking(move |conn| {
            seed_session(conn, "s-gc");
            db_store::turns::start_turn(conn, "t1", "s-gc", None)?;
            db_store::put_session_content(conn, "s-gc", &hk, "text/plain", blob_keep.as_bytes(), false)?;
            append_message(
                conn,
                "s-gc",
                Some("t1"),
                "e1",
                &Message::user("t1"),
                vec![ContentRefLink::general(hk)],
            )?;
            db_store::turns::finish_turn(
                conn,
                "t1",
                &qaqh_protocol::TurnTerminal::Completed,
                None,
            )?;

            db_store::turns::start_turn(conn, "t2", "s-gc", None)?;
            db_store::put_session_content(conn, "s-gc", &hd, "text/plain", blob_drop.as_bytes(), false)?;
            append_message(
                conn,
                "s-gc",
                Some("t2"),
                "e2",
                &Message::user("t2"),
                vec![ContentRefLink::general(hd)],
            )?;
            db_store::turns::finish_turn(
                conn,
                "t2",
                &qaqh_protocol::TurnTerminal::Completed,
                None,
            )?;
            let _ = db_store::timeline::truncate_from_turn(conn, "s-gc", "t2")?;
            Ok::<_, DbError>(())
        })
        .expect("truncate");

        let (active, keep_exists, drop_exists) = db
            .read_blocking(move |conn| {
                Ok::<_, DbError>((
                    load_active_context(conn, "s-gc")?,
                    db_store::get_session_content(conn, "s-gc", &h_keep)?.is_some(),
                    db_store::get_session_content(conn, "s-gc", &h_drop)?.is_some(),
                ))
            })
            .expect("verify");
        assert_eq!(active.messages.len(), 1);
        assert_eq!(active.messages[0].text_content(), "t1");
        assert!(keep_exists, "t1 blob must survive");
        assert!(!drop_exists, "t2 orphan blob must be GC'd");
    }

    #[test]
    fn fork_prefix_clones_and_remaps_context_entries_and_refs() {
        let (_dir, db) = open_db();
        let out = "fork-output".repeat(10);
        let h_out = qaqh_config_schema::sha256_hex(out.as_bytes());
        let ho = h_out.clone();
        db.write_blocking(move |conn| {
            seed_session(conn, "parent");
            seed_session(conn, "child");
            db_store::turns::start_turn(conn, "t1", "parent", None)?;
            db_store::tool_calls::upsert_tool_call(
                conn,
                &db_store::tool_calls::ToolCallUpsert {
                    call_id: "c1".into(),
                    session_id: "parent".into(),
                    turn_id: "t1".into(),
                    tool_name: "echo".into(),
                    args_json: Some("{}".into()),
                    status: "succeeded",
                },
            )?;
            db_store::put_session_content(conn, "parent", &ho, "text/plain", out.as_bytes(), false)?;
            append_message(
                conn,
                "parent",
                Some("t1"),
                "e1",
                &Message::assistant_with_tools(
                    "calling",
                    [qaqh_tool_core::model::ToolCall::new("echo", serde_json::json!({})).with_id("c1")],
                ),
                vec![],
            )?;
            append_message(
                conn,
                "parent",
                Some("t1"),
                "e2",
                &Message::new(
                    Role::Tool,
                    vec![ContentPart::ToolResult {
                        tool_use_id: "c1".into(),
                        name: None,
                        result: ToolOutputPayload::ok(""),
                    }],
                ),
                vec![ContentRefLink::tool_result_text(0, ho)],
            )?;
            db_store::turns::finish_turn(
                conn,
                "t1",
                &qaqh_protocol::TurnTerminal::Completed,
                None,
            )?;
            db_store::fork::fork_session_prefix(conn, "parent", "child")?;
            Ok::<_, DbError>(())
        })
        .expect("fork");

        let child_active = db
            .read_blocking(|conn| load_active_context(conn, "child"))
            .expect("child context");
        assert_eq!(child_active.messages.len(), 2);
        let child_call_id = child_active.messages[0]
            .tool_calls()
            .next()
            .and_then(|c| c.id.clone())
            .expect("remapped tool call id");
        assert_ne!(child_call_id, "c1");
        let (result_id, result_payload) = child_active.messages[1]
            .tool_results()
            .next()
            .expect("remapped tool result");
        assert_eq!(result_id, child_call_id);
        assert_eq!(result_payload.text, "fork-output".repeat(10));
    }
}
