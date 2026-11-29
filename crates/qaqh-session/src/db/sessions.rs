//! sessions 领域直查(v4.10 P5-1 自 `store.rs` 领域拆分):会话行、列表、
//! 元数据补丁、handoff 工作链、树删除与 team_mode 根开关。
//!
//! 全部函数接收 `&Connection`,由调用方在 `Db::write`/`Db::read` 闭包内组合成
//! 短事务。不做 Repository 抽象。

use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::now_ms;
use qaqh_core_vocab::{ModelSelection, SettingOverride};

// ---------------------------------------------------------------------------
// sessions
// ---------------------------------------------------------------------------

/// 新会话入库(meta 快照即列)。
#[derive(Debug, Clone)]
pub struct NewSession {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub title: String,
    pub title_source: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub tool_mode: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub custom_tools: Option<Vec<String>>,
    pub frozen_annotation: Option<String>,
    pub ephemeral: bool,
}

pub fn create_session(conn: &mut Connection, session: &NewSession) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO sessions
            (session_id, parent_session_id, title, title_source, cwd, model, tool_mode,
             model_selection, custom_tools_json,
             frozen_annotation, ephemeral, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
        params![
            session.session_id,
            session.parent_session_id,
            session.title,
            session.title_source,
            session.cwd,
            session.model,
            session.tool_mode,
            session
                .model_selection
                .as_ref()
                .map(|selection| serde_json::to_string(selection))
                .transpose()
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
            session
                .custom_tools
                .as_ref()
                .map(|tools| serde_json::to_string(tools))
                .transpose()
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
            session.frozen_annotation,
            i64::from(session.ephemeral),
            now,
        ],
    )?;
    Ok(())
}

pub fn session_tree(conn: &Connection, root: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE tree(id) AS (SELECT session_id FROM sessions WHERE session_id = ?1 \
         UNION SELECT s.session_id FROM sessions s JOIN tree ON s.parent_session_id = tree.id) \
         SELECT id FROM tree",
    )?;
    stmt.query_map([root], |row| row.get::<_, String>(0))?
        .collect()
}

/// Delete a business session and its descendants in one transaction.
pub fn delete_session_tree(conn: &mut Connection, root: &str) -> Result<Vec<String>, DbError> {
    let tx = conn.transaction()?;
    let ids = session_tree(&tx, root)?;
    if ids.is_empty() {
        return Err(DbError::SessionNotFound {
            session_id: root.to_string(),
        });
    }
    for id in &ids {
        for table in [
            "blocks",
            "tool_calls",
            "exec_sessions",
            "interactions",
            "turns",
            "session_goals",
            // session_todos* 无外键(孤儿 todo.json 不得拖垮启动),
            // 行的生命周期在这里显式收口。
            "session_todos",
            "session_todo_state",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE session_id = ?1"), [id])?;
        }
        tx.execute("DELETE FROM team_tasks WHERE root_session_id = ?1", [id])?;
        tx.execute("DELETE FROM sessions WHERE session_id = ?1", [id])?;
    }
    tx.commit()?;
    Ok(ids)
}

/// Spawn 期登记:行不存在则插入默认行,已存在则不动(幂等)。
/// 血缘后补:spawn 先建行、拿到父会话后再把 `parent_session_id` 补上——
/// 只在当前为 NULL 时写,不覆盖已有的明确血缘。
pub fn ensure_session(
    conn: &mut Connection,
    session_id: &str,
    parent_session_id: Option<&str>,
    ephemeral: bool,
) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO sessions
            (session_id, parent_session_id, title, title_source, cwd, model, tool_mode,
             ephemeral, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?1, 'user', NULL, NULL, NULL, ?3, ?4, ?4)
         ON CONFLICT(session_id) DO NOTHING",
        params![session_id, parent_session_id, i64::from(ephemeral), now],
    )?;
    if let Some(parent) = parent_session_id {
        conn.execute(
            "UPDATE sessions SET parent_session_id = ?2, updated_at_ms = ?3
             WHERE session_id = ?1 AND parent_session_id IS NULL",
            params![session_id, parent, now],
        )?;
    }
    Ok(())
}

/// 单会话业务行(元数据读取用)。
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub session_id: String,
    pub title: String,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub tool_mode: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub custom_tools: Vec<String>,
    pub frozen_annotation: Option<String>,
    pub settings_revision: u64,
    pub archived: bool,
    pub ephemeral: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// ADR-0016:handoff 工作链直接前驱(NULL = 非交接会话)。
    pub handoff_from_session_id: Option<String>,
}

pub fn session_row(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<SessionRow>> {
    conn.query_row(
        "SELECT session_id, title, cwd, model, tool_mode,
                model_selection, custom_tools_json, frozen_annotation,
                settings_revision, archived, ephemeral, created_at_ms, updated_at_ms,
                handoff_from_session_id
         FROM sessions WHERE session_id = ?1",
        [session_id],
        |row| {
            Ok(SessionRow {
                session_id: row.get(0)?,
                title: row.get(1)?,
                cwd: row.get(2)?,
                model: row.get(3)?,
                tool_mode: row.get(4)?,
                model_selection: row
                    .get::<_, Option<String>>(5)?
                    .and_then(|json| serde_json::from_str(&json).ok()),
                custom_tools: row
                    .get::<_, Option<String>>(6)?
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default(),
                frozen_annotation: row.get(7)?,
                settings_revision: row.get::<_, i64>(8)?.max(0) as u64,
                archived: row.get::<_, i64>(9)? != 0,
                ephemeral: row.get::<_, i64>(10)? != 0,
                created_at_ms: row.get(11)?,
                updated_at_ms: row.get(12)?,
                handoff_from_session_id: row.get(13)?,
            })
        },
    )
    .optional()
}

/// 行 + 回合计数,一次读取(session_meta 组装用)。
pub fn session_row_with_turn_count(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Option<(SessionRow, i64)>> {
    let count = turn_count(conn, session_id)?;
    Ok(session_row(conn, session_id)?.map(|row| (row, count)))
}

pub fn session_parent(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<String>> {
    match conn.query_row(
        "SELECT parent_session_id FROM sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, Option<String>>(0),
    ) {
        Ok(parent) => Ok(parent),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn child_session_ids(
    conn: &Connection,
    parent_session_id: &str,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT session_id FROM sessions WHERE parent_session_id = ?1 ORDER BY created_at_ms",
    )?;
    let rows = stmt.query_map([parent_session_id], |row| row.get(0))?;
    rows.collect()
}

pub fn turn_count(conn: &Connection, session_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM turns WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )
}

/// 会话列表行:列表页直接查询,不重建投影(列与 [`SessionRow`] 对齐,另带
/// 回合计数)。
#[derive(Debug, Clone)]
pub struct SessionListRow {
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub title: String,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub tool_mode: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub settings_revision: u64,
    pub turn_count: i64,
    pub archived: bool,
    pub ephemeral: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// ADR-0016 血缘:内核 fork 写入的直接前驱。
    pub handoff_from_session_id: Option<String>,
}

pub fn list_sessions(
    conn: &Connection,
    include_archived: bool,
    limit: u32,
) -> rusqlite::Result<Vec<SessionListRow>> {
    let mut stmt = conn.prepare(
        "SELECT session_id, parent_session_id, title, cwd, model,
                tool_mode, model_selection, settings_revision,
                (SELECT COUNT(*) FROM turns WHERE turns.session_id = sessions.session_id)
                    AS turn_count,
                archived, ephemeral, created_at_ms, updated_at_ms,
                handoff_from_session_id
         FROM sessions
         WHERE (?1 = 1 OR archived = 0)
         ORDER BY updated_at_ms DESC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![i64::from(include_archived), limit], |row| {
        Ok(SessionListRow {
            session_id: row.get(0)?,
            parent_session_id: row.get(1)?,
            title: row.get(2)?,
            cwd: row.get(3)?,
            model: row.get(4)?,
            tool_mode: row.get(5)?,
            model_selection: row
                .get::<_, Option<String>>(6)?
                .and_then(|json| serde_json::from_str(&json).ok()),
            settings_revision: row.get::<_, i64>(7)?.max(0) as u64,
            turn_count: row.get(8)?,
            archived: row.get::<_, i64>(9)? != 0,
            ephemeral: row.get::<_, i64>(10)? != 0,
            created_at_ms: row.get(11)?,
            updated_at_ms: row.get(12)?,
            handoff_from_session_id: row.get(13)?,
        })
    })?;
    rows.collect()
}

/// 元数据补丁的 SQLite 列投影:出现的字段写列,未出现的不动。
/// `model_selection` 的 `Use` 落 JSON、`Inherit` 清列(跟随全局默认)。
#[derive(Debug, Clone, Default)]
pub struct SessionColumnPatch {
    pub title: Option<String>,
    /// 标题来源业务列(`user`/`auto`/`migration`),不进契约;`None` = 不动该列。
    pub title_source: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub tool_mode: Option<String>,
    pub model_selection: Option<SettingOverride<ModelSelection>>,
    pub custom_tools: Option<Vec<String>>,
    pub frozen_annotation: Option<String>,
    pub archived: Option<bool>,
    pub ephemeral: Option<bool>,
    pub expected_settings_revision: Option<u64>,
    pub increment_settings_revision: bool,
}

pub fn update_session_columns(
    conn: &mut Connection,
    session_id: &str,
    patch: &SessionColumnPatch,
) -> rusqlite::Result<usize> {
    let mut sets: Vec<String> = vec!["updated_at_ms = ?1".to_string()];
    let mut values: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(now_ms())];
    // 文本列统一字符串入参;JSON 列先序列化;`None` = 不动该列。
    let mut push_column = |column: &str, value: Option<String>| {
        if let Some(value) = value {
            values.push(Box::new(value) as Box<dyn rusqlite::ToSql>);
            sets.push(format!("{column} = ?{}", values.len()));
        }
    };
    push_column("title", patch.title.clone());
    push_column("title_source", patch.title_source.clone());
    push_column("cwd", patch.cwd.clone());
    push_column("model", patch.model.clone());
    push_column("tool_mode", patch.tool_mode.clone());
    push_column(
        "model_selection",
        patch
            .model_selection
            .clone()
            .map(|selection| match selection {
                SettingOverride::Use(value) => serde_json::to_string(&value).map(Some),
                SettingOverride::Inherit => Ok(None),
            })
            .transpose()
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
            .map(|nested| nested.flatten())?,
    );
    if let Some(tools) = patch.custom_tools.as_ref() {
        let json = serde_json::to_string(tools)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        push_column("custom_tools_json", Some(json));
    }
    push_column("frozen_annotation", patch.frozen_annotation.clone());
    if matches!(patch.model_selection, Some(SettingOverride::Inherit)) {
        sets.push("model_selection = NULL".to_string());
    }
    if let Some(flag) = patch.archived {
        values.push(Box::new(i64::from(flag)) as Box<dyn rusqlite::ToSql>);
        sets.push(format!("archived = ?{}", values.len()));
    }
    if let Some(flag) = patch.ephemeral {
        values.push(Box::new(i64::from(flag)) as Box<dyn rusqlite::ToSql>);
        sets.push(format!("ephemeral = ?{}", values.len()));
    }
    if patch.increment_settings_revision {
        sets.push("settings_revision = settings_revision + 1".to_string());
    }
    values.push(Box::new(session_id.to_string()) as Box<dyn rusqlite::ToSql>);
    let placeholders: Vec<String> = (1..=values.len())
        .map(|index| format!("?{index}"))
        .collect();
    let session_id_placeholder = placeholders.last().expect("session id placeholder");
    let mut predicate = format!("session_id = {session_id_placeholder}");
    if let Some(expected_revision) = patch.expected_settings_revision {
        values.push(Box::new(expected_revision as i64) as Box<dyn rusqlite::ToSql>);
        predicate.push_str(&format!(" AND settings_revision = ?{}", values.len()));
    }
    let sql = format!("UPDATE sessions SET {} WHERE {predicate}", sets.join(", "),);
    conn.execute(&sql, rusqlite::params_from_iter(values))
}

pub fn session_settings_revision(
    conn: &Connection,
    session_id: &str,
) -> rusqlite::Result<Option<u64>> {
    conn.query_row(
        "SELECT settings_revision FROM sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, i64>(0).map(|revision| revision.max(0) as u64),
    )
    .optional()
}

pub fn session_exists(conn: &Connection, session_id: &str) -> rusqlite::Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// 元数据标量补丁(title/model/cwd/...)。
#[derive(Debug, Default, Clone)]
pub struct SessionMetaPatch {
    pub title: Option<String>,
    pub title_source: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<String>,
    pub mode: Option<String>,
    pub tool_mode: Option<String>,
    pub archived: Option<bool>,
    pub ephemeral: Option<bool>,
}

/// 更新单个标量 meta 字段(title/model/effort/mode/...)并触碰 updated_at。
pub fn patch_session_meta(
    conn: &mut Connection,
    session_id: &str,
    patch: &SessionMetaPatch,
) -> rusqlite::Result<()> {
    let now = now_ms();
    let SessionMetaPatch {
        title,
        title_source,
        cwd,
        model,
        effort,
        profile,
        mode,
        tool_mode,
        archived,
        ephemeral,
    } = patch;
    if let Some(title) = title {
        conn.execute(
            "UPDATE sessions SET title = ?2, title_source = ?3, updated_at_ms = ?4
             WHERE session_id = ?1",
            params![session_id, title, title_source, now],
        )?;
    }
    for (column, value) in [
        ("cwd", cwd),
        ("model", model),
        ("effort", effort),
        ("profile", profile),
        ("mode", mode),
        ("tool_mode", tool_mode),
    ] {
        if let Some(value) = value {
            let sql = format!(
                "UPDATE sessions SET {column} = ?2, updated_at_ms = ?3 WHERE session_id = ?1"
            );
            conn.execute(&sql, params![session_id, value, now])?;
        }
    }
    if let Some(archived) = archived {
        conn.execute(
            "UPDATE sessions SET archived = ?2, updated_at_ms = ?3 WHERE session_id = ?1",
            params![session_id, i64::from(*archived), now],
        )?;
    }
    if let Some(ephemeral) = ephemeral {
        conn.execute(
            "UPDATE sessions SET ephemeral = ?2, updated_at_ms = ?3 WHERE session_id = ?1",
            params![session_id, i64::from(*ephemeral), now],
        )?;
    }
    Ok(())
}

/// ADR-0033:AgentTeam 根开关(sessions.team_mode)。仅根会话可置位,
/// 后代继承存活根的模式——写入只经本函数,读取用 session_team_mode。
pub fn set_session_team_mode(
    conn: &Connection,
    session_id: &str,
    flag: bool,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE sessions SET team_mode = ?2, updated_at_ms = ?3 WHERE session_id = ?1",
        params![session_id, i64::from(flag), now_ms],
    )
}

/// 读取根开关:会话不存在返回 false(缺省关,与旧行为一致)。
pub fn session_team_mode(conn: &Connection, session_id: &str) -> bool {
    conn.query_row(
        "SELECT team_mode FROM sessions WHERE session_id = ?1",
        params![session_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|flag| flag != 0)
    .unwrap_or(false)
}

/// 时间线代际读取(分页 StaleCursor 门禁的权威来源;快照携带)。
pub fn timeline_epoch(conn: &Connection, session_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT timeline_epoch FROM sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, i64>(0).map(|epoch| epoch.max(0) as u64),
    )
    .optional()
    .map(|epoch| epoch.unwrap_or(0))
}
