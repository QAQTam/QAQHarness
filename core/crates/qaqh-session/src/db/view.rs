
use rusqlite::{Connection, OptionalExtension};

use qaqh_protocol::{ContentRef, InputId, SessionId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_protocol::{BlockView, BlockKind, TranscriptPage, TurnSummary};

use super::projection::{
    block_view, exec_session_view, latest_compaction, load_subagents, ms, parse_typed,
    tool_call_view, tool_mode_column,
};
use super::sessions;
use super::util;
use super::DbError;

pub fn load_session_snapshot(
    conn: &Connection,
    session_id: &str,
    tail_blocks: u32,
) -> Result<qaqh_protocol::SessionSnapshot, DbError> {
    if !sessions::session_exists(conn, session_id)? {
        return Err(DbError::SessionNotFound {
            session_id: session_id.to_string(),
        });
    }
    let row = sessions::session_row(conn, session_id)?.ok_or_else(|| DbError::SessionNotFound {
        session_id: session_id.to_string(),
    })?;
    let turns_summary = load_turns(conn, session_id)?;
    let tail = load_tail_blocks(conn, session_id, tail_blocks)?;
    let tool_calls = tool_calls_for_blocks(conn, session_id, &tail, true)?;
    let interactions = super::interactions::pending_interactions(conn, session_id)?
        .into_iter()
        .map(|row| row.view())
        .collect::<Result<Vec<_>, DbError>>()?;
    let exec_sessions = super::exec_sessions::exec_sessions_for_bootstrap(conn, session_id)?
        .into_iter()
        .map(|row| exec_session_view(conn, &row))
        .collect::<Result<Vec<_>, DbError>>()?;

    let active_phase = super::turns::active_turn_phase(conn, session_id)?;
    let activity = if !interactions.is_empty() {
        qaqh_protocol::ActivityState::WaitingUser
    } else {
        match active_phase.as_deref() {
            Some("waiting_user") => qaqh_protocol::ActivityState::WaitingUser,
            Some("cancelling") => qaqh_protocol::ActivityState::Cancelling,
            Some(_) => qaqh_protocol::ActivityState::Running,
            None => qaqh_protocol::ActivityState::Idle,
        }
    };
    let goal = super::goals::resolve_goal(conn, session_id)?
        .as_ref()
        .map(super::goals::goal_view);
    let pinned_compaction = latest_compaction(conn, session_id)?;
    let tool_mode = tool_mode_column(conn, session_id, &row)?;
    let workspace_id = super::workspace::workspace_of(conn, session_id)
        .ok()
        .flatten()
        .map(qaqh_protocol::WorkspaceId::new)
        .transpose()
        .map_err(|error| DbError::Corrupt(format!("workspace id: {error}")))?;

    Ok(qaqh_protocol::SessionSnapshot {
        session_id: SessionId::new(session_id)
            .map_err(|error| DbError::Corrupt(format!("session id: {error}")))?,
        title: session_title(conn, session_id)?,
        workspace_id,
        cwd: row.cwd.clone(),
        archived: row.archived,
        settings_revision: row.settings_revision,
        model_selection: row.model_selection.clone(),
        activity,
        timeline_epoch: sessions::timeline_epoch(conn, session_id)?,
        seq: 0,
        turns: turns_summary,
        tail_blocks: tail,
        tool_calls,
        pending_interactions: interactions,
        exec_sessions,
        subagents: load_subagents(conn, session_id)?,
        goal,
        pinned_compaction,
        tool_mode,
        custom_tools: row.custom_tools.clone(),
        handoff_from: row
            .handoff_from_session_id
            .clone()
            .map(SessionId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("handoff session id: {error}")))?,
        created_at_ms: ms(row.created_at_ms),
        surfaces: super::surfaces::load_all(conn, session_id)?,
        backend: backend_from_row(&row),
        acp_options: None,
    })
}

fn backend_from_row(row: &sessions::SessionRow) -> qaqh_protocol::MemberBackend {
    match row.backend_kind.as_str() {
        "acp" => qaqh_protocol::MemberBackend::Acp {
            agent_id: row.acp_agent_id.clone().unwrap_or_default(),
        },
        _ => qaqh_protocol::MemberBackend::NativeSession,
    }
}

fn load_tail_blocks(
    conn: &Connection,
    session_id: &str,
    tail_blocks: u32,
) -> Result<Vec<BlockView>, DbError> {
    let page = super::timeline::read_transcript_page(conn, session_id, None, tail_blocks)?;
    let mut blocks = Vec::with_capacity(page.len());
    for block in &page {
        blocks.push(block_view(block)?);
    }
    if page.len() == tail_blocks as usize
        && let Some(first) = page.first()
        && super::timeline::has_blocks_before(conn, session_id, first.ord)?
    {
        let boundary = match page.iter().find_map(|block| block.turn_id.clone()) {
            Some(turn_id) => {
                super::timeline::min_turn_block_ord(conn, session_id, &turn_id)?
                    .unwrap_or(first.ord)
            }
            None => first.ord,
        };
        if super::timeline::min_block_ord(conn, session_id)?.is_some_and(|min| boundary > min) {
            let mut rewound = Vec::new();
            if let Some(compaction) =
                super::timeline::latest_compaction_before(conn, session_id, boundary)?
            {
                rewound.push(compaction);
            }
            for block in super::timeline::read_transcript_from(conn, session_id, boundary)? {
                rewound.push(block);
            }
            blocks = rewound
                .iter()
                .map(block_view)
                .collect::<Result<Vec<_>, DbError>>()?;
        }
    }
    Ok(blocks)
}

pub fn transcript_page(
    conn: &Connection,
    session_id: &str,
    before_ord: u64,
    limit: u32,
    timeline_epoch: u64,
) -> Result<TranscriptPage, DbError> {
    if !sessions::session_exists(conn, session_id)? {
        return Err(DbError::SessionNotFound {
            session_id: session_id.to_string(),
        });
    }
    let current_epoch = sessions::timeline_epoch(conn, session_id)?;
    if current_epoch != timeline_epoch {
        return Err(DbError::StaleCursor {
            expected: current_epoch,
            found: timeline_epoch,
        });
    }
    let page = super::timeline::read_transcript_page(
        conn,
        session_id,
        if before_ord == 0 {
            None
        } else {
            Some(before_ord as i64)
        },
        limit,
    )?;
    let blocks = page
        .iter()
        .map(block_view)
        .collect::<Result<Vec<_>, DbError>>()?;

    let tool_calls = tool_calls_for_blocks(conn, session_id, &blocks, false)?;
    let has_older = page.first().is_some_and(|first| {
        super::timeline::has_blocks_before(conn, session_id, first.ord).unwrap_or(false)
    });
    let next_before_ord = if page.len() < limit as usize || !has_older {
        None
    } else {
        page.first().map(|first| ms(first.ord))
    };
    Ok(TranscriptPage {
        blocks,
        tool_calls,
        next_before_ord,
        timeline_epoch: current_epoch,
    })
}

fn tool_calls_for_blocks(
    conn: &Connection,
    session_id: &str,
    blocks: &[BlockView],
    include_unfinished: bool,
) -> Result<Vec<qaqh_protocol::ToolCallView>, DbError> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut call_ids = Vec::new();
    for block in blocks {
        if let Some(call_id) = block.tool_call_id.as_ref() {
            let raw = call_id.as_str();
            if seen.insert(raw.to_string()) {
                call_ids.push(raw.to_string());
            }
        }
    }
    let mut rows = super::tool_calls::tool_calls_by_ids(conn, session_id, &call_ids)?;
    if include_unfinished {
        let mut loaded: std::collections::HashSet<String> =
            rows.iter().map(|row| row.call_id.clone()).collect();
        for call in super::tool_calls::unfinished_tool_calls(conn, session_id)? {
            if loaded.insert(call.call_id.clone()) {
                rows.push(call);
            }
        }
        rows.sort_by_key(|row| row.started_at_ms);
    }
    rows.iter()
        .map(|call| tool_call_view(conn, call))
        .collect()
}

fn load_turns(conn: &Connection, session_id: &str) -> Result<Vec<TurnSummary>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT turn_id, input_id, phase, terminal, error_code, error_message, usage_blob, seq, started_at_ms
         FROM turns WHERE session_id = ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map([session_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<Vec<u8>>>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })?;
    let mut summaries = Vec::new();
    for row in rows {
        let (turn_id, input_id, phase, terminal, error_code, error_message, usage_blob, seq, started) =
            row?;
        let who = format!("turn {turn_id}");
        let terminal_view = match terminal.as_deref() {
            None => None,
            Some(text) => Some(turns_terminal_from_columns(
                &who,
                text,
                error_code,
                error_message,
            )?),
        };
        let phase = match terminal_view {
            Some(_) => None,
            None => Some(match phase.as_deref() {
                Some("running") | None => TurnPhase::Running,
                Some("waiting_user") => TurnPhase::WaitingUser,
                Some("cancelling") => TurnPhase::Cancelling,
                Some(other) => {
                    return Err(DbError::Corrupt(format!(
                        "turn {turn_id}: unknown phase {other:?}"
                    )));
                }
            }),
        };
        let usage = util::postcard_decode::<UsageInfo>(&who, "usage", usage_blob)?;
        summaries.push(TurnSummary {
            turn_id: TurnId::new(turn_id)
                .map_err(|error| DbError::Corrupt(format!("turn id: {error}")))?,
            input_id: input_id
                .map(InputId::new)
                .transpose()
                .map_err(|error| DbError::Corrupt(format!("input id: {error}")))?,
            ordinal: ms(seq),
            phase,
            terminal: terminal_view,
            usage,
            started_at_ms: ms(started),
        });
    }
    Ok(summaries)
}

fn turns_terminal_from_columns(
    who: &str,
    terminal: &str,
    error_code: Option<String>,
    error_message: Option<String>,
) -> Result<TurnTerminal, DbError> {
    match terminal {
        "completed" => Ok(TurnTerminal::Completed),
        "failed" => Ok(TurnTerminal::Failed {
            code: error_code
                .ok_or_else(|| DbError::Corrupt(format!("{who}: failed without error_code")))?,
            message: error_message
                .ok_or_else(|| DbError::Corrupt(format!("{who}: failed without error_message")))?,
        }),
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

pub fn session_title(conn: &Connection, session_id: &str) -> Result<Option<String>, DbError> {
    let mut stmt = conn.prepare("SELECT title FROM sessions WHERE session_id = ?1")?;
    let title: Option<String> = stmt
        .query_row([session_id], |row| row.get(0))
        .optional()
        .map_err(rusqlite_error)?;
    Ok(title.filter(|title| !title.is_empty()))
}

fn rusqlite_error(error: rusqlite::Error) -> DbError {
    DbError::Corrupt(format!("query failed: {error}"))
}

pub fn turn_answer_text(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<String, DbError> {
    let mut stmt = conn.prepare(
        "SELECT payload_json FROM blocks
         WHERE session_id = ?1 AND turn_id = ?2 AND kind = 'answer'
         ORDER BY ord",
    )?;
    let rows = stmt
        .query_map([session_id, turn_id], |row| row.get::<_, String>(0))
        .map_err(rusqlite_error)?;
    let mut answer = String::new();
    for row in rows {
        let payload = row.map_err(rusqlite_error)?;
        if let Ok(BlockView {
            kind: BlockKind::Answer,
            content: ContentRef::Inline { text },
            ..
        }) = serde_json::from_str::<BlockView>(&payload)
        {
            answer.push_str(&text);
        }
    }
    Ok(answer)
}

pub fn turn_input_text(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<String, DbError> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload_json FROM blocks
             WHERE session_id = ?1 AND turn_id = ?2 AND kind = 'user'
             ORDER BY ord LIMIT 1",
            rusqlite::params![session_id, turn_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(rusqlite_error)?;
    let Some(payload) = payload else {
        return Ok(String::new());
    };
    if let Ok(BlockView {
        kind: BlockKind::User,
        content: ContentRef::Inline { text },
        ..
    }) = serde_json::from_str::<BlockView>(&payload)
    {
        return Ok(text);
    }
    Ok(String::new())
}

pub fn spawn_names(
    conn: &Connection,
) -> Result<std::collections::HashMap<String, String>, DbError> {
    let mut names = std::collections::HashMap::new();
    for call in super::tool_calls::all_calls_with_spawn_effects(conn)? {
        for effect in &call.effects {
            let qaqh_protocol::ToolEffectView::SubagentSpawned {
                child_session_id,
                name,
                ..
            } = effect;
            names.insert(child_session_id.as_str().to_string(), name.clone());
        }
    }
    Ok(names)
}

pub fn inter_agent_deliveries(
    conn: &Connection,
    session_ids: &[String],
    limit: i64,
) -> Result<Vec<qaqh_protocol::InterAgentView>, DbError> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let marks: Vec<String> = session_ids.iter().map(|_| "?".to_string()).collect();
    let sql = format!(
        "SELECT payload_json FROM blocks
         WHERE kind = 'user' AND payload_json LIKE '%\"inter_agent\"%'
           AND session_id IN ({})
         ORDER BY created_at_ms DESC, ord DESC
         LIMIT ?",
        marks.join(",")
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut binds: Vec<&dyn rusqlite::types::ToSql> = session_ids
        .iter()
        .map(|id| id as &dyn rusqlite::types::ToSql)
        .collect();
    binds.push(&limit);
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), |row| {
        row.get::<_, String>(0)
    })?;
    let mut views = Vec::new();
    for row in rows {
        let payload = row?;
        let block = parse_typed::<BlockView>("block", "inter-agent input payload", &payload)?;
        if let Some(view) = block.inter_agent {
            views.push(view);
        }
    }
    Ok(views)
}

pub fn turn_inter_agent_view(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<Option<qaqh_protocol::InterAgentView>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT payload_json FROM blocks
         WHERE kind = 'user' AND session_id = ?1 AND turn_id = ?2
           AND payload_json LIKE '%\"inter_agent\"%'
         ORDER BY ord DESC
         LIMIT 1",
    )?;
    let mut rows = stmt.query_map(rusqlite::params![session_id, turn_id], |row| {
        row.get::<_, String>(0)
    })?;
    let Some(payload) = rows.next().transpose()? else {
        return Ok(None);
    };
    let block = parse_typed::<BlockView>("block", "inter-agent input payload", &payload)?;
    Ok(block.inter_agent)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnToolCallTraceEntry {
    pub tool_name: String,
    pub status: String,
    pub args_json: Option<String>,
}

/// Ordered tool-call trace for one turn without output/result payloads.
pub fn turn_tool_call_trace(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<Vec<TurnToolCallTraceEntry>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT tool_name, status, args_json
         FROM tool_calls
         WHERE session_id = ?1 AND turn_id = ?2
         ORDER BY started_at_ms, rowid",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![session_id, turn_id], |row| {
            Ok(TurnToolCallTraceEntry {
                tool_name: row.get(0)?,
                status: row.get(1)?,
                args_json: row.get(2)?,
            })
        })
        .map_err(rusqlite_error)?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(rusqlite_error)?);
    }
    Ok(entries)
}
