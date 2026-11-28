//! V3 快照组装(v4.10 P5-1):业务表直查 → `qaqh_ringing_v3::SessionSnapshot` /
//! `TranscriptPage` 直接生成入口(spec §1.3),不经过旧契约读模型。
//!
//! 所有 typed 载荷在写入侧保存 serde/postcard 形式,此处反序列化;坏数据返回
//! `Corrupt` 报错,不静默降级。`seq` 水位由 owner 填写(先取水位、再读库)。
//! 行 → V3 视图的字段投影在 [`super::projection`]。

use rusqlite::{Connection, OptionalExtension};

use qaqh_core_vocab::{ContentRef, InputId, SessionId, TurnId, TurnPhase, TurnTerminal, UsageInfo};
use qaqh_ringing_v3::{BlockView, BlockKind, TranscriptPage, TurnSummary};

use super::projection::{
    block_view, exec_session_view, latest_compaction, load_subagents, ms, parse_typed,
    tool_call_view, tool_mode_column,
};
use super::sessions;
use super::util;
use super::DbError;

/// 从业务表组装 V3 首屏快照(`seq` 由 owner 水位覆盖,此处恒 0)。
pub fn load_session_snapshot(
    conn: &Connection,
    session_id: &str,
    tail_blocks: u32,
) -> Result<qaqh_ringing_v3::SessionSnapshot, DbError> {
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
    let tool_calls = tool_call_views(conn, session_id)?;
    let interactions = super::interactions::pending_interactions(conn, session_id)?
        .into_iter()
        .map(|row| row.view())
        .collect::<Result<Vec<_>, DbError>>()?;
    let exec_sessions = super::exec_sessions::exec_sessions_for_bootstrap(conn, session_id)?
        .into_iter()
        .map(|row| exec_session_view(conn, &row))
        .collect::<Result<Vec<_>, DbError>>()?;

    // activity 由活动回合 phase 直接派生(spec §4.4);未决交互优先于 running,
    // 避免 waiting_user 被遮蔽。
    let active_phase = super::turns::active_turn_phase(conn, session_id)?;
    let activity = if !interactions.is_empty() {
        qaqh_core_vocab::ActivityState::WaitingUser
    } else {
        match active_phase.as_deref() {
            Some("waiting_user") => qaqh_core_vocab::ActivityState::WaitingUser,
            Some("cancelling") => qaqh_core_vocab::ActivityState::Cancelling,
            Some(_) => qaqh_core_vocab::ActivityState::Running,
            None => qaqh_core_vocab::ActivityState::Idle,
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
        .map(qaqh_core_vocab::WorkspaceId::new)
        .transpose()
        .map_err(|error| DbError::Corrupt(format!("workspace id: {error}")))?;

    Ok(qaqh_ringing_v3::SessionSnapshot {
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
            .map(SessionId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("handoff session id: {error}")))?,
        created_at_ms: ms(row.created_at_ms),
    })
}

/// 尾窗:最近 `tail_blocks` 块;截断时向前回退到回合边界(截断点不得落在某回合
/// 的块中间),并把被截区域最近一条 compaction 摘要头插。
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

/// 向上翻页(`TranscriptPage`):`timeline_epoch` 失配一律 `StaleCursor`,
/// 不允许「尽量拼一下」。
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
    // 本页关联的工具调用(跨页工具归属:同 id 同视图)。
    let turn_ids: Vec<String> = blocks
        .iter()
        .filter_map(|block| block.turn_id.as_ref().map(|turn| turn.as_str().to_string()))
        .collect();
    let mut tool_calls = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for turn_id in &turn_ids {
        for call in super::tool_calls::tool_calls_for_turn(conn, session_id, turn_id)? {
            if seen.insert(call.call_id.clone()) {
                tool_calls.push(tool_call_view(conn, &call)?);
            }
        }
    }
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

fn tool_call_views(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<qaqh_ringing_v3::ToolCallView>, DbError> {
    super::tool_calls::recent_tool_calls(conn, session_id, 500)?
        .iter()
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

/// 终态列 → vocab `TurnTerminal`(与 turns.rs 同律,缺 error_code 视为损坏)。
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

/// `sessions.title`;空串归一为 None(创建时默认 '')。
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

/// ADR-0014:回读指定回合的答复文本(answer 块按 payload 的 kind=Answer 过滤,
/// ord 序拼接)。新 loop 的答复恒为 inline;外置大内容属旧框架,不在此列。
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

/// ADR-0015:触发回合的输入块正文(首块)。goal 续跑引擎用它识别自动续跑轮。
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

/// ADR-0014:子会话 id → spawn 名(`SubagentSpawned` effect 是血缘命名权威)。
pub fn spawn_names(
    conn: &Connection,
) -> Result<std::collections::HashMap<String, String>, DbError> {
    let mut names = std::collections::HashMap::new();
    for call in super::tool_calls::all_calls_with_spawn_effects(conn)? {
        for effect in &call.effects {
            let qaqh_ringing_v3::ToolEffectView::SubagentSpawned {
                child_session_id,
                name,
                ..
            } = effect;
            names.insert(child_session_id.as_str().to_string(), name.clone());
        }
    }
    Ok(names)
}

/// Team inbox 投递监视:从集合内会话的 canonical blocks 提取 inter-agent 视图。
///
/// 持久事实源唯一 —— `BlockView.inter_agent`(`blocks.payload_json`)。内核
/// mailbox 是运行内存态,回合边界合流即落此块。署名寻址升格 `InterAgentActor`
/// (ADR-0019)由消费端判别,本投影原样透传视图。
pub fn inter_agent_deliveries(
    conn: &Connection,
    session_ids: &[String],
    limit: i64,
) -> Result<Vec<qaqh_ringing_v3::InterAgentView>, DbError> {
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
