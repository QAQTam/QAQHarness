use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::now_ms;
use qaqh_protocol::{ModelSelection, SettingOverride};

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
    pub backend_kind: String,
    pub acp_agent_id: Option<String>,
}

pub fn create_session(conn: &Connection, session: &NewSession) -> rusqlite::Result<()> {
    let now = now_ms();
    conn.execute(
        "INSERT INTO sessions
            (session_id, parent_session_id, title, title_source, cwd, model, tool_mode,
             model_selection, custom_tools_json,
             frozen_annotation, ephemeral, backend_kind, acp_agent_id, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)",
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
            session.backend_kind,
            session.acp_agent_id,
            now,
        ],
    )?;
    Ok(())
}

pub fn set_acp_session_id(
    conn: &Connection,
    session_id: &str,
    acp_session_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE sessions SET acp_session_id = ?2, updated_at_ms = ?3
         WHERE session_id = ?1 AND backend_kind = 'acp'",
        params![session_id, acp_session_id, now_ms()],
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
            "context_entries",
            "blocks",
            "tool_calls",
            "exec_sessions",
            "interactions",
            "turns",
            "session_goals",
            "session_todos",
            "session_todo_state",
            "surfaces",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE session_id = ?1"), [id])?;
        }
        tx.execute("DELETE FROM team_members WHERE head_session_id = ?1", [id])?;
        tx.execute("DELETE FROM sessions WHERE session_id = ?1", [id])?;
    }
    tx.commit()?;
    Ok(ids)
}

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

    pub handoff_from_session_id: Option<String>,

    pub backend_kind: String,
    pub acp_agent_id: Option<String>,
    pub acp_session_id: Option<String>,
}

pub fn session_row(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<SessionRow>> {
    conn.query_row(
        "SELECT session_id, title, cwd, model, tool_mode,
                model_selection, custom_tools_json, frozen_annotation,
                settings_revision, archived, ephemeral, created_at_ms, updated_at_ms,
                handoff_from_session_id, backend_kind, acp_agent_id, acp_session_id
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
                backend_kind: row.get(14)?,
                acp_agent_id: row.get(15)?,
                acp_session_id: row.get(16)?,
            })
        },
    )
    .optional()
}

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

    pub handoff_from_session_id: Option<String>,
    pub backend_kind: String,
    pub acp_agent_id: Option<String>,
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
                handoff_from_session_id, backend_kind, acp_agent_id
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
            backend_kind: row.get(14)?,
            acp_agent_id: row.get(15)?,
        })
    })?;
    rows.collect()
}

#[derive(Debug, Clone, Default)]
pub struct SessionColumnPatch {
    pub title: Option<String>,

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

pub fn session_team_mode(conn: &Connection, session_id: &str) -> bool {
    conn.query_row(
        "SELECT team_mode FROM sessions WHERE session_id = ?1",
        params![session_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|flag| flag != 0)
    .unwrap_or(false)
}

pub fn timeline_epoch(conn: &Connection, session_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT timeline_epoch FROM sessions WHERE session_id = ?1",
        [session_id],
        |row| row.get::<_, i64>(0).map(|epoch| epoch.max(0) as u64),
    )
    .optional()
    .map(|epoch| epoch.unwrap_or(0))
}

#[cfg(test)]
mod backend_tests {
    use super::*;
    use crate::db::Db;

    fn acp_session() -> NewSession {
        NewSession {
            session_id: "SES-ACP-1".into(),
            parent_session_id: None,
            title: "agy 会话".into(),
            title_source: Some("user".into()),
            cwd: Some("/tmp".into()),
            model: None,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "acp".into(),
            acp_agent_id: Some("agy".into()),
        }
    }

    #[test]
    fn acp_backend_columns_round_trip_and_bind_is_atomic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        db.write_blocking(|conn| {
            create_session(conn, &acp_session())?;
            set_acp_session_id(conn, "SES-ACP-1", "acp-123")
        })
        .expect("create and bind");

        let row = db
            .read_blocking(|conn| session_row(conn, "SES-ACP-1"))
            .expect("read")
            .expect("row exists");
        assert_eq!(row.backend_kind, "acp");
        assert_eq!(row.acp_agent_id.as_deref(), Some("agy"));
        assert_eq!(row.acp_session_id.as_deref(), Some("acp-123"));
    }
}
