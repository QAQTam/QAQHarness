//! 行 → V3 视图投影(v4.10 P5-1 自 view.rs 领域拆分):`ToolCallView` /
//! `ExecSessionSnapshot` / `BlockView` / 子代理摘要的唯一转换点。
//!
//! 快照与事件共用同一条投影路径(settle 事件从已提交行读取),保证
//! bootstrap 与实时面永不漂移。坏数据 fail-closed(`Corrupt`),不静默降级。

use rusqlite::{Connection, OptionalExtension, params};

use qaqh_core_vocab::{
    ContentHash, ContentRef, ExecSessionId, ExecStopReason, InteractionId, SessionId, ToolCallId,
    TurnId, TurnTerminal,
};
use qaqh_ringing_v3::{
    BlockView, CompactionSummary, ExecCancelReasonView, ExecInterruptReasonView, ExecOutcomeView,
    ExecSessionSnapshot, ExecSessionStateView, SubagentSummary, TeamAgentResidency,
    TeamAgentStatus, ToolCallView, ToolEffectView,
};

use super::DbError;
use super::exec_sessions::{ExecSessionRow, state_from_json};
use super::tool_calls::{ToolCallRow, status_to_view};
use super::turns;
use super::contents;

pub(super) fn ms(value: i64) -> u64 {
    value.max(0) as u64
}

pub(super) fn parse_typed<T: serde::de::DeserializeOwned>(
    who: &str,
    label: &str,
    text: &str,
) -> Result<T, DbError> {
    serde_json::from_str(text).map_err(|error| DbError::Corrupt(format!("{who} {label}: {error}")))
}

/// blocks 行 → V3 `BlockView`(payload 是唯一权威;`ord` 列权威回填)。
pub fn block_view(block: &super::timeline::BlockRow) -> Result<BlockView, DbError> {
    let text = block.payload_json.as_deref().ok_or_else(|| {
        DbError::Corrupt(format!("block {} has no payload_json", block.block_id))
    })?;
    let mut view: BlockView = parse_typed("block", "payload", text)?;
    view.ord = ms(block.ord);
    Ok(view)
}

/// 结构化行 → V3 `ToolCallView`(小内容内联,外置输出走 Blob)。
pub fn tool_call_view(conn: &Connection, call: &ToolCallRow) -> Result<ToolCallView, DbError> {
    let who = format!("tool call {}", call.call_id);
    let output = match (&call.output_content_id, &call.output_text) {
        (Some(content_id), _) => {
            let hash = ContentHash::from_hex(&contents::bare_content_id(content_id))
                .map_err(|error| DbError::Corrupt(format!("{who} output hash: {error}")))?;
            let len = content_len(conn, &call.session_id, content_id).unwrap_or(0);
            Some(ContentRef::Blob {
                hash,
                len: len.max(0) as u64,
            })
        }
        (None, Some(text)) => Some(ContentRef::Inline {
            text: text.clone(),
        }),
        (None, None) => None,
    };
    let diff = call
        .diff_text
        .clone()
        .map(|text| ContentRef::Inline { text });
    let args = call
        .args_json
        .clone()
        .map(|text| ContentRef::Inline { text });
    Ok(ToolCallView {
        tool_call_id: ToolCallId::new(call.call_id.clone())
            .map_err(|error| DbError::Corrupt(format!("{who} id: {error}")))?,
        turn_id: Some(
            TurnId::new(call.turn_id.clone())
                .map_err(|error| DbError::Corrupt(format!("{who} turn id: {error}")))?,
        ),
        tool_name: call.tool_name.clone(),
        status: status_to_view(&call.status)?,
        started_at_ms: ms(call.started_at_ms),
        finished_at_ms: call.finished_at_ms.map(ms),
        args,
        output,
        output_truncated: call.output_truncated,
        diff,
        code_delta: call.code_delta.clone(),
        metrics: call.metrics.clone(),
        exec_session_id: call
            .exec_session_id
            .clone()
            .map(ExecSessionId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("{who} exec id: {error}")))?,
        interaction_id: call
            .interaction_id
            .clone()
            .map(InteractionId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("{who} interaction id: {error}")))?,
        effects: call.effects.clone(),
        view: call.view.clone(),
        failure: call.failure.clone(),
    })
}

/// session_contents BLOB 长度(O(1) 元数据,不读正文)。
fn content_len(conn: &Connection, session_id: &str, content_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(length(bytes), 0) FROM session_contents
         WHERE session_id = ?1 AND content_id IN (?2, 'sha256:' || ?2)",
        params![session_id, contents::bare_content_id(content_id)],
        |row| row.get(0),
    )
    .optional()
    .map(|len| len.unwrap_or(0))
}

/// 执行会话行 → V3 快照(状态机映射见下;不重新推断)。
pub fn exec_session_view(
    conn: &Connection,
    row: &ExecSessionRow,
) -> Result<ExecSessionSnapshot, DbError> {
    let state = state_from_json(&row.exec_session_id, &row.state_json)?;
    let view_state = map_exec_state(&state);
    let finished = row.state_kind != "running";
    let exit_code = match (
        &view_state,
        row.exec_session_id.as_str(),
    ) {
        (
            ExecSessionStateView::Finished {
                outcome: ExecOutcomeView::Exited { exit_code },
            },
            _,
        ) => Some(*exit_code),
        _ => None,
    };
    let output: Option<ContentRef> = match row.output_content_id.as_deref() {
        Some(content_id) => {
            let hash = ContentHash::from_hex(&contents::bare_content_id(content_id)).map_err(
                |error| {
                    DbError::Corrupt(format!(
                        "exec {}: output hash: {error}",
                        row.exec_session_id
                    ))
                },
            )?;
            let len = content_len(conn, &row.session_id, content_id).unwrap_or(0);
            Some(ContentRef::Blob {
                hash,
                len: len.max(0) as u64,
            })
        }
        None => None,
    };
    Ok(ExecSessionSnapshot {
        exec_session_id: ExecSessionId::new(row.exec_session_id.clone())
            .map_err(|error| DbError::Corrupt(format!("exec id: {error}")))?,
        command: row.command.clone(),
        tty: row.tty,
        finished,
        exit_code,
        next_offset: row.next_offset,
        output,
        state: view_state,
        owner_session_id: SessionId::new(row.session_id.clone())
            .map_err(|error| DbError::Corrupt(format!("exec owner: {error}")))?,
        origin_turn_id: row
            .origin_turn_id
            .clone()
            .filter(|id| !id.is_empty())
            .map(TurnId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("exec turn id: {error}")))?,
        origin_call_id: row
            .origin_call_id
            .clone()
            .filter(|id| !id.is_empty())
            .map(ToolCallId::new)
            .transpose()
            .map_err(|error| DbError::Corrupt(format!("exec call id: {error}")))?,
        cwd: row.cwd.clone(),
        started_at_ms: ms(row.started_at_ms),
        finished_at_ms: row.finished_at_ms.map(ms),
        output_preview: row.output_preview.clone(),
        preview_start_offset: row.preview_start_offset,
        output_complete: row.output_complete,
        capture_omitted_bytes: row.capture_omitted_bytes,
        stream_dropped_bytes: row.stream_dropped_bytes,
    })
}

/// vocab `ExecSessionState` → V3 `ExecSessionStateView`(process-tools 状态机
/// 一比一映射;`Failed` 是中断收口,vocab 无 `Stopping` 中间态)。
pub fn map_exec_state(state: &qaqh_core_vocab::ExecSessionState) -> ExecSessionStateView {
    use ExecSessionStateView as V;
    match state {
        qaqh_core_vocab::ExecSessionState::Running => V::Running,
        qaqh_core_vocab::ExecSessionState::Exited { exit_code } => V::Finished {
            outcome: ExecOutcomeView::Exited {
                exit_code: *exit_code,
            },
        },
        qaqh_core_vocab::ExecSessionState::Killed { reason } => V::Finished {
            outcome: ExecOutcomeView::Cancelled {
                reason: map_stop_reason(*reason),
                exit_code: None,
            },
        },
        qaqh_core_vocab::ExecSessionState::TimedOut => V::Finished {
            outcome: ExecOutcomeView::TimedOut { exit_code: None },
        },
        qaqh_core_vocab::ExecSessionState::Cancelled => V::Finished {
            outcome: ExecOutcomeView::Cancelled {
                reason: ExecCancelReasonView::TurnCancel,
                exit_code: None,
            },
        },
        qaqh_core_vocab::ExecSessionState::Failed { reason } => V::Finished {
            outcome: ExecOutcomeView::Interrupted {
                reason: if reason == "daemon_restart" {
                    ExecInterruptReasonView::DaemonRestart
                } else {
                    ExecInterruptReasonView::LostExecution
                },
            },
        },
    }
}

fn map_stop_reason(reason: ExecStopReason) -> ExecCancelReasonView {
    match reason {
        ExecStopReason::UserStop => ExecCancelReasonView::Interrupt,
        ExecStopReason::TurnCancelled => ExecCancelReasonView::TurnCancel,
        ExecStopReason::IdleTimeout => ExecCancelReasonView::Terminate,
        ExecStopReason::Shutdown => ExecCancelReasonView::Shutdown,
        ExecStopReason::QuotaExceeded => ExecCancelReasonView::Terminate,
    }
}

/// 子代理花名册:spawn 工具调用的 `SubagentSpawned` effect 是血缘权威,
/// 子会话业务回合终态推导状态。
pub fn load_subagents(conn: &Connection, session_id: &str) -> Result<Vec<SubagentSummary>, DbError> {
    let mut subagents = Vec::new();
    for call in super::tool_calls::calls_with_spawn_effects(conn, session_id)? {
        for effect in &call.effects {
            let ToolEffectView::SubagentSpawned {
                child_session_id,
                name,
                ..
            } = effect;
            let status = child_team_status(conn, child_session_id.as_str())?;
            subagents.push(SubagentSummary {
                session_id: SessionId::new(child_session_id.as_str().to_string())
                    .map_err(|error| DbError::Corrupt(format!("subagent id: {error}")))?,
                nickname: Some(name.clone()).filter(|name| !name.is_empty()),
                status,
                residency: TeamAgentResidency::Unloaded,
            });
        }
    }
    Ok(subagents)
}

/// 子会话终态 → TeamAgentStatus(ADR-0018:outcome 权威,不猜)。
fn child_team_status(conn: &Connection, child_session_id: &str) -> Result<TeamAgentStatus, DbError> {
    let terminal = turns::last_turn_terminal(conn, child_session_id)?.map(|(_, terminal)| terminal);
    Ok(match terminal {
        None => TeamAgentStatus::Running,
        Some(TurnTerminal::Completed) => TeamAgentStatus::Completed,
        Some(TurnTerminal::Failed { .. }) => TeamAgentStatus::Errored,
        Some(TurnTerminal::Cancelled { .. }) | Some(TurnTerminal::Interrupted { .. }) => {
            TeamAgentStatus::Interrupted
        }
    })
}

/// 最新压缩摘要(kind='compaction' 块的 `CompactionSummary` payload)。
pub fn latest_compaction(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<CompactionSummary>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT payload_json, created_at_ms FROM blocks
         WHERE session_id = ?1 AND kind = 'compaction'
         ORDER BY ord DESC LIMIT 1",
    )?;
    let row: Option<(Option<String>, i64)> = stmt
        .query_row([session_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    let Some((Some(payload), created_at_ms)) = row else {
        return Ok(None);
    };
    let mut summary: CompactionSummary = parse_typed("compaction", "payload", &payload)?;
    summary.pinned_at_ms = ms(created_at_ms);
    Ok(Some(summary))
}

/// `sessions.tool_mode` → vocab `ToolMode`(Custom 白名单已在行内)。
pub fn tool_mode_column(
    _conn: &Connection,
    session_id: &str,
    row: &super::sessions::SessionRow,
) -> Result<qaqh_core_vocab::ToolMode, DbError> {
    qaqh_core_vocab::ToolMode::from_runtime_mode(row.tool_mode.as_deref())
        .map_err(|error| DbError::Corrupt(format!("session {session_id} tool mode: {error}")))
}
