//! 纯血业务 schema(v4.10 P5-1):`SCHEMA_VERSION = 20`,**零迁移阶梯**。
//!
//! 版本策略(spec §1.2 Fail-Closed):库版本不等于 20(无论是旧 5..13 阶梯产物
//! 还是未来未知代际)一律 `DbError::UnsupportedSchema`,禁止任何
//! `ALTER TABLE` / migrate-on-read 历史兼容路径——删库重建是唯一的升级方式。
//!
//! 结构化纪律:
//! - `tool_calls` 直接存强类型列 + postcard BLOB(`view_postcard` /
//!   `failure_postcard` / `code_delta_blob` / `metrics_blob` / `effects_blob`),
//!   禁止旧 `state_json` 糊;
//! - `turns` 终态走 `terminal`/`error_code`/`error_message`/`usage_blob`
//!   强类型列,不设 outcome 黑洞 JSON;
//! - `blocks.payload_json` 存 `qaqh_ringing_v3::BlockView` serde,
//!   `interactions.payload_json` 存 `qaqh_ringing_v3::InteractionView` serde,
//!   `exec_sessions.state_json` 存 `qaqh_core_vocab::ExecSessionState` serde。

use rusqlite::{Connection, TransactionBehavior};

use super::DbError;

pub const SCHEMA_VERSION: u32 = 20;

/// 纯血门禁:低于本版本的存量库(含旧 5..13 阶梯)直接拒绝打开。
pub const MIN_SUPPORTED_SCHEMA: u32 = 20;

const DDL: &str = r#"
CREATE TABLE sessions (
    session_id        TEXT PRIMARY KEY,
    parent_session_id TEXT,
    title             TEXT NOT NULL DEFAULT '',
    title_source      TEXT,
    cwd               TEXT,
    model             TEXT,
    tool_mode         TEXT,
    model_selection   TEXT,
    custom_tools_json TEXT,
    frozen_annotation TEXT,
    settings_revision INTEGER NOT NULL DEFAULT 0,
    archived          INTEGER NOT NULL DEFAULT 0,
    team_mode         INTEGER NOT NULL DEFAULT 0,
    ephemeral         INTEGER NOT NULL DEFAULT 0,
    -- ADR-0015 切片F:handoff 工作链(from = 封箱来源会话;sealed = 封箱标记)。
    handoff_from_session_id TEXT,
    handoff_sealed_at_ms    INTEGER,
    -- v4.10 P5-1:时间线代际(truncate_from_turn 递增;分页 StaleCursor 门禁)。
    timeline_epoch    INTEGER NOT NULL DEFAULT 0,
    created_at_ms     INTEGER NOT NULL,
    updated_at_ms     INTEGER NOT NULL
);
CREATE INDEX idx_sessions_updated ON sessions(updated_at_ms);

CREATE TABLE turns (
    turn_id        TEXT PRIMARY KEY,
    session_id     TEXT NOT NULL REFERENCES sessions(session_id),
    seq            INTEGER NOT NULL,
    input_id       TEXT,
    phase          TEXT,
    -- 终态强类型列:NULL = 活跃回合;否则 completed/failed/cancelled/interrupted。
    terminal       TEXT,
    error_code     TEXT,
    error_message  TEXT,
    usage_blob     BLOB, -- postcard(Option<qaqh_core_vocab::UsageInfo>)
    started_at_ms  INTEGER NOT NULL,
    finished_at_ms INTEGER
);
CREATE INDEX idx_turns_session ON turns(session_id, seq);

CREATE TABLE blocks (
    block_id      TEXT PRIMARY KEY,
    session_id    TEXT NOT NULL,
    turn_id       TEXT REFERENCES turns(turn_id),
    ord           INTEGER NOT NULL,
    kind          TEXT NOT NULL,
    text          TEXT,
    call_id       TEXT,
    payload_json  TEXT,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_blocks_turn ON blocks(turn_id, ord);
CREATE INDEX idx_blocks_session ON blocks(session_id, ord);

CREATE TABLE tool_calls (
    call_id            TEXT PRIMARY KEY,
    turn_id            TEXT NOT NULL REFERENCES turns(turn_id),
    session_id         TEXT NOT NULL REFERENCES sessions(session_id),
    tool_name          TEXT NOT NULL,
    status             TEXT NOT NULL, -- 'pending'|'awaiting_interaction'|'running'|'cancelling'|'succeeded'|'failed'|'cancelled'|'indeterminate'
    args_json          TEXT,
    output_text        TEXT,
    output_content_id  TEXT,
    output_truncated   INTEGER NOT NULL DEFAULT 0,
    diff_text          TEXT,
    code_delta_blob    BLOB,          -- postcard(Option<CodeDeltaView>)
    metrics_blob       BLOB,          -- postcard(Option<ToolMetricsView>)
    effects_blob       BLOB,          -- postcard(Vec<ToolEffectView>)
    view_postcard      BLOB,          -- postcard(Option<ToolArtifactView>)
    failure_postcard   BLOB,          -- postcard(Option<ToolFailureView>)
    exec_session_id    TEXT,
    interaction_id     TEXT,
    started_at_ms      INTEGER NOT NULL,
    finished_at_ms     INTEGER
);
CREATE INDEX idx_tool_calls_session ON tool_calls(session_id, started_at_ms);
CREATE INDEX idx_tool_calls_turn ON tool_calls(turn_id);
CREATE INDEX idx_tool_calls_exec ON tool_calls(exec_session_id);

CREATE TABLE exec_sessions (
    exec_session_id       TEXT PRIMARY KEY,
    session_id            TEXT NOT NULL,
    origin_turn_id        TEXT,
    origin_call_id        TEXT,
    epoch                 INTEGER NOT NULL DEFAULT 0,
    tty                   INTEGER NOT NULL DEFAULT 0,
    pty_cols              INTEGER,
    pty_rows              INTEGER,
    command               TEXT NOT NULL DEFAULT '',
    cwd                   TEXT,
    state_json            TEXT NOT NULL,
    state_kind            TEXT NOT NULL,
    started_at_ms         INTEGER NOT NULL,
    finished_at_ms        INTEGER,
    next_offset           INTEGER NOT NULL DEFAULT 0,
    output_complete       INTEGER NOT NULL DEFAULT 1,
    capture_omitted_bytes INTEGER NOT NULL DEFAULT 0,
    stream_dropped_bytes  INTEGER NOT NULL DEFAULT 0,
    output_content_id     TEXT,
    output_preview        TEXT NOT NULL DEFAULT '',
    preview_start_offset  INTEGER NOT NULL DEFAULT 0,
    updated_at_ms         INTEGER NOT NULL
);
CREATE INDEX idx_exec_sessions_session ON exec_sessions(session_id, started_at_ms);

CREATE TABLE interactions (
    interaction_id TEXT PRIMARY KEY,
    session_id     TEXT NOT NULL,
    turn_id        TEXT,
    call_id        TEXT,
    kind           TEXT NOT NULL,
    payload_json   TEXT NOT NULL,
    status         TEXT NOT NULL,
    decision_json  TEXT,
    created_at_ms  INTEGER NOT NULL,
    resolved_at_ms INTEGER
);
CREATE INDEX idx_interactions_pending ON interactions(session_id, status);

CREATE TABLE session_contents (
    session_id  TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    content_id  TEXT NOT NULL,
    media_type  TEXT NOT NULL,
    bytes       BLOB NOT NULL,
    truncated   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, content_id)
);

CREATE TABLE workspaces (
    workspace_id TEXT PRIMARY KEY,
    path         TEXT NOT NULL,
    title        TEXT NOT NULL,
    order_index  INTEGER NOT NULL UNIQUE
);
CREATE TABLE workspace_sessions (
    session_id   TEXT PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE,
    workspace_id TEXT NOT NULL REFERENCES workspaces(workspace_id) ON DELETE CASCADE
);
CREATE INDEX idx_workspace_sessions_workspace ON workspace_sessions(workspace_id);

-- ADR-0015:会话持久目标。每会话至多一个(UNIQUE),状态与用量是唯一权威;
-- empty_turns 是续跑空回复审计计数(落库,跨 idle 卸载/重启存活)。
CREATE TABLE session_goals (
    goal_id       TEXT PRIMARY KEY,
    session_id    TEXT NOT NULL UNIQUE REFERENCES sessions(session_id) ON DELETE CASCADE,
    objective     TEXT NOT NULL,
    status        TEXT NOT NULL,
    token_budget  INTEGER,
    tokens_used   INTEGER NOT NULL DEFAULT 0,
    time_used_ms  INTEGER NOT NULL DEFAULT 0,
    empty_turns   INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_session_goals_status ON session_goals(status);

CREATE TABLE team_tasks (
    task_id          TEXT PRIMARY KEY,
    root_session_id  TEXT NOT NULL,
    title            TEXT NOT NULL,
    description_ref  TEXT,
    state            TEXT NOT NULL,
    owner_path       TEXT,
    owner_session_id TEXT,
    claim_epoch      INTEGER NOT NULL DEFAULT 0,
    result_ref       TEXT,
    write_scopes     TEXT,
    created_by       TEXT NOT NULL,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL
);
CREATE INDEX idx_team_tasks_root ON team_tasks(root_session_id, state);

CREATE TABLE team_task_dependencies (
    task_id    TEXT NOT NULL REFERENCES team_tasks(task_id) ON DELETE CASCADE,
    depends_on TEXT NOT NULL,
    PRIMARY KEY (task_id, depends_on)
);

CREATE TABLE team_task_artifacts (
    task_id     TEXT NOT NULL REFERENCES team_tasks(task_id) ON DELETE CASCADE,
    content_id  TEXT NOT NULL,
    media_type  TEXT NOT NULL,
    added_at_ms INTEGER NOT NULL
);

CREATE TABLE team_task_acceptance (
    task_id    TEXT PRIMARY KEY REFERENCES team_tasks(task_id) ON DELETE CASCADE,
    items_json TEXT NOT NULL
);

-- schema 12 收编的四类野生账本(session_todos/session_todo_state 刻意不带外键:
-- 孤儿 todo.json 不得拖垮启动,行删除由 delete_session_tree 显式收口)。
CREATE TABLE session_todos (
    session_id   TEXT NOT NULL,
    ord          INTEGER NOT NULL,
    todo_id      TEXT NOT NULL,
    title        TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    status       TEXT NOT NULL,
    evidence     TEXT,
    PRIMARY KEY (session_id, ord)
);

CREATE TABLE session_todo_state (
    session_id       TEXT PRIMARY KEY,
    mode             TEXT NOT NULL DEFAULT 'manual',
    current_id       TEXT,
    auto_turns       INTEGER NOT NULL DEFAULT 0,
    max_auto_turns   INTEGER NOT NULL DEFAULT 24,
    archived         INTEGER NOT NULL DEFAULT 0,
    cleared_notified INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE paired_devices (
    device_id     TEXT PRIMARY KEY,
    name          TEXT NOT NULL DEFAULT '',
    platform      TEXT NOT NULL DEFAULT '',
    scope         TEXT NOT NULL,
    token_digest  TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    last_seen_ms  INTEGER NOT NULL
);

CREATE TABLE command_receipts (
    command_id        TEXT PRIMARY KEY,
    fingerprint       TEXT NOT NULL,
    client_session_id TEXT,
    state             TEXT NOT NULL,
    terminal_event_id TEXT,
    error_code        TEXT,
    result_json       TEXT,
    sync_result_json  TEXT,
    accepted_at_ms    INTEGER NOT NULL
);
CREATE INDEX idx_command_receipts_owner ON command_receipts(client_session_id, accepted_at_ms);

CREATE TABLE quota_reservations (
    reservation_id   TEXT PRIMARY KEY,
    root_session_id  TEXT NOT NULL,
    child_session_id TEXT,
    kind             TEXT NOT NULL,
    amount           INTEGER NOT NULL,
    canonical_key    TEXT NOT NULL DEFAULT '',
    state            TEXT NOT NULL,
    release_reason   TEXT,
    reserved_at_ms   INTEGER NOT NULL,
    settled_at_ms    INTEGER
);
CREATE INDEX idx_quota_reservations_root ON quota_reservations(root_session_id, state);
CREATE INDEX idx_quota_reservations_child ON quota_reservations(child_session_id);
"#;

/// 初始化 schema:空库建 v20;已有库版本必须恰为 20,否则 Fail-Closed 拒绝
/// (spec §1.2:禁止任何 migrate-on-read / ALTER 升级路径)。
pub fn initialize(conn: &mut Connection) -> Result<(), DbError> {
    // 版本读取、DDL 和版本提交共用写事务,避免并发启动重复决定迁移。
    let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    tx.execute(
        "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)",
        [],
    )?;
    let existing: Option<u32> = tx.query_row("SELECT MAX(version) FROM schema_version", [], |row| {
        row.get(0)
    })?;
    match existing {
        // 空库:直接建 v20。
        None => {
            tx.execute_batch(DDL)?;
        }
        // 恰为当前版本:幂等重开。
        Some(found) if found == SCHEMA_VERSION => {}
        // 其余一律拒绝:旧的 5..13 阶梯库、未来未知代际,同一条 Fail-Closed 路。
        Some(found) => {
            return Err(DbError::UnsupportedSchema {
                found,
                expected: SCHEMA_VERSION,
            });
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO schema_version (version) VALUES (?1)",
        [SCHEMA_VERSION],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn open_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        (dir, db)
    }

    #[test]
    fn fresh_database_opens_at_schema_20() {
        let (_dir, db) = open_db();
        let version: u32 = db
            .read_blocking(|conn| {
                conn.query_row("SELECT MAX(version) FROM schema_version", [], |row| row.get(0))
            })
            .expect("read schema version");
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn reopening_current_version_is_idempotent() {
        let (_dir, db) = open_db();
        drop(db);
        let second = Db::open(_dir.path().join("qaqh.db")).expect("reopen");
        assert_eq!(
            second
                .read_blocking(|conn| {
                    conn.query_row::<u32, _, _>(
                        "SELECT MAX(version) FROM schema_version",
                        [],
                        |row| row.get(0),
                    )
                })
                .expect("read schema version"),
            SCHEMA_VERSION
        );
    }
}
