
use rusqlite::{Connection, TransactionBehavior};

use super::DbError;

pub const SCHEMA_VERSION: u32 = 27;

pub const MIN_SUPPORTED_SCHEMA: u32 = 27;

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
    -- ADR-0069: 会话执行后端（'native' | 'acp'）与外部 ACP 会话身份。
    backend_kind      TEXT NOT NULL DEFAULT 'native',
    acp_agent_id      TEXT,
    acp_session_id    TEXT,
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
    usage_blob     BLOB, -- postcard(Option<qaqh_protocol::UsageInfo>)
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

CREATE TABLE context_entries (
    entry_id      TEXT PRIMARY KEY,
    session_id    TEXT NOT NULL REFERENCES sessions(session_id),
    turn_id       TEXT REFERENCES turns(turn_id),
    seq           INTEGER NOT NULL,
    kind          TEXT NOT NULL,
    payload_json  TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE INDEX idx_context_entries_session ON context_entries(session_id, seq);

CREATE TABLE context_content_refs (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    entry_id   TEXT NOT NULL REFERENCES context_entries(entry_id) ON DELETE CASCADE,
    part_index INTEGER NOT NULL DEFAULT -1,
    content_id TEXT NOT NULL,
    PRIMARY KEY (session_id, entry_id, part_index, content_id)
);
CREATE INDEX idx_context_content_refs_content ON context_content_refs(session_id, content_id);

CREATE TABLE tool_calls (
    call_id            TEXT PRIMARY KEY,
    turn_id            TEXT NOT NULL REFERENCES turns(turn_id),
    session_id         TEXT NOT NULL REFERENCES sessions(session_id),
    tool_name          TEXT NOT NULL,
    description        TEXT,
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

-- ADR-0053:平等团队容器。`teams` 是协作权威,成员链头指针在 `team_members`。
CREATE TABLE teams (
    team_id        TEXT PRIMARY KEY,
    lead_member_id TEXT,
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL
);

CREATE TABLE team_members (
    member_id          TEXT PRIMARY KEY,
    team_id            TEXT NOT NULL REFERENCES teams(team_id) ON DELETE CASCADE,
    name               TEXT NOT NULL,
    role               TEXT NOT NULL,
    interaction_policy TEXT NOT NULL,
    head_session_id    TEXT NOT NULL,
    reply_to_member_id TEXT,
    created_at_ms      INTEGER NOT NULL,
    updated_at_ms      INTEGER NOT NULL,
    UNIQUE (team_id, name)
);
CREATE INDEX idx_team_members_head ON team_members(head_session_id);

CREATE TABLE team_tasks (
    task_id          TEXT PRIMARY KEY,
    team_id          TEXT NOT NULL REFERENCES teams(team_id) ON DELETE CASCADE,
    title            TEXT NOT NULL,
    description_ref  TEXT,
    state            TEXT NOT NULL,
    owner_member_id  TEXT,
    claim_epoch      INTEGER NOT NULL DEFAULT 0,
    result_ref       TEXT,
    write_scopes     TEXT,
    created_by       TEXT NOT NULL,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL
);
CREATE INDEX idx_team_tasks_team ON team_tasks(team_id, state);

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

CREATE TABLE surfaces (
    session_id       TEXT NOT NULL,
    surface_id       TEXT NOT NULL,
    surface_postcard BLOB NOT NULL,
    revision         INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL,
    PRIMARY KEY (session_id, surface_id)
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
CREATE INDEX idx_command_receipts_accepted_at ON command_receipts(accepted_at_ms);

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

pub fn initialize(conn: &mut Connection) -> Result<(), DbError> {

    let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    tx.execute(
        "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL)",
        [],
    )?;
    let existing: Option<u32> = tx.query_row("SELECT MAX(version) FROM schema_version", [], |row| {
        row.get(0)
    })?;
    match existing {

        None => {
            tx.execute_batch(DDL)?;
        }

        Some(found) if found == SCHEMA_VERSION => {}

        Some(found) => {
            return Err(DbError::UnsupportedSchema {
                found,
                expected: SCHEMA_VERSION,
            });
        }
    }
    // 纯增量幂等索引（不改表形状/不动数据）：既有库补建按 `accepted_at_ms` 的过期清理索引。
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_command_receipts_accepted_at \
         ON command_receipts(accepted_at_ms)",
        [],
    )?;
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
