//! exec_sessions 领域直查(v4.10 P5-1 自 `store.rs` 领域拆分):身份与终态持久化,
//! 高频输出块只在内存捕获(ADR-0017)。
//!
//! `state_json` 存 `qaqh_core_vocab::ExecSessionState` serde(process-tools 状态机
//! 一比一);`state_kind` 冗余列取 snake_case 变体名,非终态恒为 `running`。

use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::now_ms;
use qaqh_core_vocab::ExecSessionState;

/// 执行会话行:身份、归属、启动信息、state 与输出统计。
#[derive(Debug, Clone)]
pub struct ExecSessionRow {
    pub exec_session_id: String,
    pub session_id: String,
    pub origin_turn_id: Option<String>,
    pub origin_call_id: Option<String>,
    pub tty: bool,
    pub command: String,
    pub cwd: Option<String>,
    /// `qaqh_core_vocab::ExecSessionState` 的 serde 形式。
    pub state_json: String,
    pub state_kind: String,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub next_offset: u64,
    pub output_complete: bool,
    pub capture_omitted_bytes: u64,
    pub stream_dropped_bytes: u64,
    /// 终态权威输出的 session_contents 引用(裸 hex)。
    pub output_content_id: Option<String>,
    /// 有界尾窗摘要(终态时落库;非终态以 manager 内存视图为准)。
    pub output_preview: String,
    pub preview_start_offset: u64,
}

impl ExecSessionRow {
    /// vocab 状态 → `(state_json, state_kind, finished)`。序列化失败按
    /// `running` 兜底并响亮记日志(状态机值本身可安全降级,无业务黑洞)。
    pub fn state_columns(state: &ExecSessionState) -> (String, &'static str, bool) {
        let kind = match state {
            ExecSessionState::Running => "running",
            ExecSessionState::Exited { .. } => "exited",
            ExecSessionState::Killed { .. } => "killed",
            ExecSessionState::TimedOut => "timed_out",
            ExecSessionState::Cancelled => "cancelled",
            ExecSessionState::Failed { .. } => "failed",
        };
        let json = match serde_json::to_string(state) {
            Ok(json) => json,
            Err(error) => {
                log::error!("[db] exec session state serialize failed: {error}");
                "{\"kind\":\"Running\"}".to_string()
            }
        };
        let finished = kind != "running";
        (json, kind, finished)
    }
}

/// 行内 state_json → vocab 状态(坏数据 fail-closed)。
pub fn state_from_json(exec_session_id: &str, json: &str) -> Result<ExecSessionState, DbError> {
    serde_json::from_str(json).map_err(|error| {
        DbError::Corrupt(format!("exec session {exec_session_id}: state: {error}"))
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RestartRecovery {
    pub exec_sessions: usize,
    pub tool_calls: usize,
    pub turns: usize,
    pub interactions: usize,
}

impl RestartRecovery {
    pub fn total(self) -> usize {
        self.exec_sessions + self.tool_calls + self.turns + self.interactions
    }
}

/// Settle every persisted nonterminal fact from the previous daemon epoch.
/// OS processes are never reattached after restart.
pub fn recover_after_restart(conn: &mut Connection) -> rusqlite::Result<RestartRecovery> {
    let tx = conn.transaction()?;
    let now = now_ms();
    let exec_state = serde_json::to_string(&ExecSessionState::Failed {
        reason: "daemon_restart".to_string(),
    })
    .expect("exec session state serialization is infallible");

    let recovery = RestartRecovery {
        exec_sessions: tx.execute(
            "UPDATE exec_sessions
             SET state_json = ?1, state_kind = 'failed', finished_at_ms = ?2,
                 output_complete = 0, updated_at_ms = ?2
             WHERE state_kind = 'running'",
            params![exec_state, now],
        )?,
        tool_calls: super::tool_calls::recover_unfinished_tool_calls_tx(
            &tx,
            &qaqh_ringing_v3::ToolFailureView {
                stage: "process".to_string(),
                code: "daemon_restart".to_string(),
                retryable: false,
                summary: "daemon restarted before the tool call settled".to_string(),
                recovery_hint: Some("re-run the tool call".to_string()),
            },
            now,
        )?,
        turns: tx.execute(
            "UPDATE turns
             SET terminal = 'interrupted', error_code = 'daemon_restart', finished_at_ms = ?1,
                 phase = NULL
             WHERE terminal IS NULL",
            params![now],
        )?,
        interactions: tx.execute(
            "UPDATE interactions
             SET status = 'cancelled', decision_json = 'null', resolved_at_ms = ?1
             WHERE status = 'pending'",
            params![now],
        )?,
    };
    tx.commit()?;
    Ok(recovery)
}

/// Persist the authoritative in-memory tail snapshot before publishing its output event.
pub fn update_exec_session_progress(
    conn: &Connection,
    exec_session_id: &str,
    next_offset: u64,
    output_preview: &str,
    preview_start_offset: u64,
    capture_omitted_bytes: u64,
    stream_dropped_bytes: u64,
) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "UPDATE exec_sessions
         SET next_offset = ?2, output_preview = ?3, preview_start_offset = ?4,
             capture_omitted_bytes = ?5, stream_dropped_bytes = ?6, updated_at_ms = ?7
         WHERE exec_session_id = ?1 AND state_kind = 'running' AND next_offset <= ?2",
        params![
            exec_session_id,
            next_offset as i64,
            output_preview,
            preview_start_offset as i64,
            capture_omitted_bytes as i64,
            stream_dropped_bytes as i64,
            now_ms(),
        ],
    )?;
    Ok(changed > 0)
}

pub fn upsert_exec_session(conn: &mut Connection, row: &ExecSessionRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO exec_sessions
            (exec_session_id, session_id, origin_turn_id, origin_call_id, tty, command, cwd,
             state_json, state_kind, started_at_ms, finished_at_ms, next_offset,
             output_complete, capture_omitted_bytes, stream_dropped_bytes,
             output_content_id, output_preview, preview_start_offset, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
         ON CONFLICT(exec_session_id) DO UPDATE SET
            state_json = excluded.state_json,
            state_kind = excluded.state_kind,
            finished_at_ms = excluded.finished_at_ms,
            next_offset = excluded.next_offset,
            output_complete = excluded.output_complete,
            capture_omitted_bytes = excluded.capture_omitted_bytes,
            stream_dropped_bytes = excluded.stream_dropped_bytes,
            output_content_id = excluded.output_content_id,
            output_preview = excluded.output_preview,
            preview_start_offset = excluded.preview_start_offset,
            updated_at_ms = excluded.updated_at_ms",
        params![
            row.exec_session_id,
            row.session_id,
            row.origin_turn_id,
            row.origin_call_id,
            i64::from(row.tty),
            row.command,
            row.cwd,
            row.state_json,
            row.state_kind,
            row.started_at_ms,
            row.finished_at_ms,
            row.next_offset as i64,
            i64::from(row.output_complete),
            row.capture_omitted_bytes as i64,
            row.stream_dropped_bytes as i64,
            row.output_content_id,
            row.output_preview,
            row.preview_start_offset as i64,
            now_ms(),
        ],
    )?;
    Ok(())
}

/// 终态一次性落库:已终态的行不可改写(幂等重放返回 false)。
pub fn finish_exec_session(
    conn: &mut Connection,
    exec_session_id: &str,
    state_json: &str,
    state_kind: &str,
    finished_at_ms: i64,
    output_complete: bool,
    output_content_id: Option<&str>,
    output_text: Option<&str>,
    output_truncated: bool,
    output_preview: &str,
    preview_start_offset: u64,
) -> rusqlite::Result<bool> {
    let tx = conn.transaction()?;
    let session_id = tx
        .query_row(
            "SELECT session_id FROM exec_sessions
             WHERE exec_session_id = ?1 AND state_kind = 'running'",
            [exec_session_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let Some(session_id) = session_id else {
        tx.rollback()?;
        return Ok(false);
    };
    // 库内统一裸 hex:wire ref `sha256:<hex>` 由视图边界组装。
    let generated_content_id = output_text.map(|text| {
        use sha2::Digest as _;
        hex::encode(sha2::Sha256::digest(text.as_bytes()))
    });
    let content_id = output_content_id.or(generated_content_id.as_deref());
    if let (Some(content_id), Some(text)) = (content_id, output_text) {
        super::contents::put_session_content(
            &tx,
            &session_id,
            content_id,
            "text/plain; charset=utf-8",
            text.as_bytes(),
            output_truncated,
        )?;
    }
    let changed = tx.execute(
        "UPDATE exec_sessions
         SET state_json = ?2, state_kind = ?3, finished_at_ms = ?4,
             output_complete = ?5, output_content_id = ?6, output_preview = ?7,
             preview_start_offset = ?8, updated_at_ms = ?4
         WHERE exec_session_id = ?1 AND state_kind = 'running'",
        params![
            exec_session_id,
            state_json,
            state_kind,
            finished_at_ms,
            i64::from(output_complete),
            content_id,
            output_preview,
            preview_start_offset as i64,
        ],
    )?;
    tx.commit()?;
    Ok(changed > 0)
}

/// bootstrap 读面:全部非终态 + 最近 32 个终态摘要。
pub fn exec_sessions_for_bootstrap(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Vec<ExecSessionRow>> {
    let sql = format!(
        "SELECT {EXEC_SESSION_COLUMNS}
         FROM exec_sessions
         WHERE session_id = ?1 AND state_kind = 'running'
         UNION ALL
         SELECT {EXEC_SESSION_COLUMNS}
         FROM exec_sessions
         WHERE session_id = ?1 AND state_kind != 'running'
         ORDER BY started_at_ms DESC LIMIT 32"
    );
    read_exec_sessions_sql(conn, &sql, session_id)
}

/// 命令面按 ID 查找(越属校验前先定位)。
pub fn exec_session_by_id(
    conn: &Connection,
    exec_session_id: &str,
) -> rusqlite::Result<Option<ExecSessionRow>> {
    let sql = format!(
        "SELECT {EXEC_SESSION_COLUMNS}
         FROM exec_sessions WHERE exec_session_id = ?1"
    );
    Ok(read_exec_sessions_sql(conn, &sql, exec_session_id)?
        .into_iter()
        .next())
}

const EXEC_SESSION_COLUMNS: &str =
    "exec_session_id, session_id, origin_turn_id, origin_call_id, tty, command, cwd, \
     state_json, state_kind, started_at_ms, finished_at_ms, next_offset, \
     output_complete, capture_omitted_bytes, stream_dropped_bytes, \
     output_content_id, output_preview, preview_start_offset";

fn read_exec_sessions_sql(
    conn: &Connection,
    sql: &str,
    key: &str,
) -> rusqlite::Result<Vec<ExecSessionRow>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([key], |row| {
        Ok(ExecSessionRow {
            exec_session_id: row.get(0)?,
            session_id: row.get(1)?,
            origin_turn_id: row.get(2)?,
            origin_call_id: row.get(3)?,
            tty: row.get::<_, i64>(4)? != 0,
            command: row.get(5)?,
            cwd: row.get(6)?,
            state_json: row.get(7)?,
            state_kind: row.get(8)?,
            started_at_ms: row.get(9)?,
            finished_at_ms: row.get(10)?,
            next_offset: row.get::<_, i64>(11)?.max(0) as u64,
            output_complete: row.get::<_, i64>(12)? != 0,
            capture_omitted_bytes: row.get::<_, i64>(13)?.max(0) as u64,
            stream_dropped_bytes: row.get::<_, i64>(14)?.max(0) as u64,
            output_content_id: row.get(15)?,
            output_preview: row.get(16)?,
            preview_start_offset: row.get::<_, i64>(17)?.max(0) as u64,
        })
    })?;
    rows.collect()
}

/// 读取会话关联执行会话的输出水位(exec 日志对账用)。
pub fn exec_session_watermark(
    conn: &Connection,
    exec_session_id: &str,
) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT next_offset FROM exec_sessions WHERE exec_session_id = ?1",
        [exec_session_id],
        |row| row.get::<_, i64>(0).map(|offset| offset.max(0) as u64),
    )
    .optional()
    .map(|watermark| watermark.unwrap_or(0))
}
