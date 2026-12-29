
use rusqlite::{Connection, OptionalExtension, params};

pub const TASK_OPEN: &str = "open";
pub const TASK_CLAIMED: &str = "claimed";
pub const TASK_COMPLETED: &str = "completed";
pub const TASK_CLOSED: &str = "closed";
pub const TASK_CANCELLED: &str = "cancelled";

pub fn is_terminal_state(state: &str) -> bool {
    matches!(state, TASK_CLOSED | TASK_CANCELLED)
}

fn satisfies_dependency(state: &str) -> bool {
    matches!(state, TASK_COMPLETED | TASK_CLOSED)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TeamTaskRow {
    pub task_id: String,
    pub team_id: String,
    pub title: String,
    pub description_ref: Option<String>,
    pub state: String,
    pub owner_member_id: Option<String>,
    pub claim_epoch: i64,
    pub result_ref: Option<String>,

    pub write_scopes: Vec<String>,
    pub created_by: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub depends_on: Vec<String>,

    pub artifacts: Vec<(String, String, i64)>,
    pub acceptance: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NewTeamTask<'a> {
    pub task_id: &'a str,
    pub team_id: &'a str,
    pub title: &'a str,
    pub description_ref: Option<&'a str>,

    pub write_scopes: &'a [String],
    pub created_by: &'a str,
    pub created_at_ms: i64,
}

pub fn task_insert(conn: &Connection, task: &NewTeamTask<'_>) -> rusqlite::Result<()> {
    let write_scopes = if task.write_scopes.is_empty() {
        None
    } else {
        Some(
            serde_json::to_string(task.write_scopes)
                .expect("write_scopes json serialization cannot fail"),
        )
    };
    conn.execute(
        "INSERT INTO team_tasks
            (task_id, team_id, title, description_ref, state, claim_epoch,
             write_scopes, created_by, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8, ?8)",
        params![
            task.task_id,
            task.team_id,
            task.title,
            task.description_ref,
            TASK_OPEN,
            write_scopes,
            task.created_by,
            task.created_at_ms,
        ],
    )?;
    Ok(())
}

const TASK_COLUMNS: &str = "task_id, team_id, title, description_ref, state,
    owner_member_id, claim_epoch, result_ref, write_scopes, created_by,
    created_at_ms, updated_at_ms";

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TeamTaskRow> {
    Ok(TeamTaskRow {
        task_id: row.get(0)?,
        team_id: row.get(1)?,
        title: row.get(2)?,
        description_ref: row.get(3)?,
        state: row.get(4)?,
        owner_member_id: row.get(5)?,
        claim_epoch: row.get(6)?,
        result_ref: row.get(7)?,

        write_scopes: row
            .get::<_, Option<String>>(8)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default(),
        created_by: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
        depends_on: Vec::new(),
        artifacts: Vec::new(),
        acceptance: Vec::new(),
    })
}

fn attach_task_children(conn: &Connection, tasks: &mut [TeamTaskRow]) -> rusqlite::Result<()> {
    for task in tasks {
        let mut stmt = conn.prepare(
            "SELECT depends_on FROM team_task_dependencies WHERE task_id = ?1 ORDER BY rowid",
        )?;
        task.depends_on = stmt
            .query_map([&task.task_id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut stmt = conn.prepare(
            "SELECT content_id, media_type, added_at_ms FROM team_task_artifacts
             WHERE task_id = ?1 ORDER BY added_at_ms, rowid",
        )?;
        task.artifacts = stmt
            .query_map([&task.task_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let acceptance: Option<String> = conn
            .query_row(
                "SELECT items_json FROM team_task_acceptance WHERE task_id = ?1",
                [&task.task_id],
                |row| row.get(0),
            )
            .optional()?;
        task.acceptance = acceptance
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
    }
    Ok(())
}

pub fn task_get(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
) -> rusqlite::Result<Option<TeamTaskRow>> {
    let mut tasks: Vec<TeamTaskRow> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM team_tasks WHERE task_id = ?1 AND team_id = ?2"
        ))?;
        stmt.query_map(params![task_id, team_id], map_task_row)?
            .collect::<Result<Vec<_>, _>>()?
    };
    attach_task_children(conn, &mut tasks)?;
    Ok(tasks.pop())
}

pub fn task_list(
    conn: &Connection,
    team_id: &str,
    state: Option<&str>,
) -> rusqlite::Result<Vec<TeamTaskRow>> {
    let mut tasks: Vec<TeamTaskRow> = match state {
        Some(state) => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM team_tasks WHERE team_id = ?1 AND state = ?2
                 ORDER BY created_at_ms"
            ))?;
            stmt.query_map(params![team_id, state], map_task_row)?
                .collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {TASK_COLUMNS} FROM team_tasks WHERE team_id = ?1
                 ORDER BY created_at_ms"
            ))?;
            stmt.query_map([team_id], map_task_row)?
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    attach_task_children(conn, &mut tasks)?;
    Ok(tasks)
}

pub fn task_count(conn: &Connection, team_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM team_tasks WHERE team_id = ?1",
        [team_id],
        |row| row.get(0),
    )
}

pub fn task_claim(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    owner_member_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    let unmet = unmet_dependency_count(conn, team_id, task_id)?;
    if unmet > 0 {
        return Err(format!(
            "task {task_id} is not ready: {unmet} unmet dependencies"
        ));
    }
    let changed = conn
        .execute(
            "UPDATE team_tasks SET state = ?4, owner_member_id = ?5,
                claim_epoch = claim_epoch + 1, updated_at_ms = ?6
             WHERE task_id = ?1 AND team_id = ?2 AND state = ?3",
            params![
                task_id,
                team_id,
                TASK_OPEN,
                TASK_CLAIMED,
                owner_member_id,
                now_ms
            ],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!("task {task_id} is not open; claim requires Open"));
    }
    Ok(())
}

fn unmet_dependency_count(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM team_task_dependencies d
         JOIN team_tasks t ON t.task_id = d.task_id AND t.team_id = ?2
         LEFT JOIN team_tasks p ON p.task_id = d.depends_on
         WHERE d.task_id = ?1
           AND (p.task_id IS NULL OR p.state NOT IN ('completed','closed'))",
        params![task_id, team_id],
        |row| row.get(0),
    )
    .map_err(|error| error.to_string())
}

pub fn task_reassign(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    owner_member_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE team_tasks SET state = ?3, owner_member_id = ?4,
                claim_epoch = claim_epoch + 1, updated_at_ms = ?5
             WHERE task_id = ?1 AND team_id = ?2 AND state IN ('open','claimed')",
            params![
                task_id,
                team_id,
                TASK_CLAIMED,
                owner_member_id,
                now_ms
            ],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!(
            "task {task_id} not found or is terminal; reassign requires an active task"
        ));
    }
    Ok(())
}

pub fn task_release(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    owner_member_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE team_tasks SET state = ?4, owner_member_id = NULL, updated_at_ms = ?5
             WHERE task_id = ?1 AND team_id = ?2 AND state = ?3 AND owner_member_id = ?6",
            params![
                task_id,
                team_id,
                TASK_CLAIMED,
                TASK_OPEN,
                now_ms,
                owner_member_id
            ],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!("task {task_id} is not claimed by {owner_member_id}"));
    }
    Ok(())
}

fn task_state_of(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
) -> Result<String, String> {
    conn.query_row(
        "SELECT state FROM team_tasks WHERE task_id = ?1 AND team_id = ?2",
        params![task_id, team_id],
        |row| row.get(0),
    )
    .map_err(|_| format!("task not found: {task_id}"))
}

pub fn task_add_dependency(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    depends_on: &str,
    now_ms: i64,
) -> Result<(), String> {
    let state = task_state_of(conn, team_id, task_id)?;
    if is_terminal_state(&state) {
        return Err(format!(
            "task {task_id} is terminal; cannot add dependencies"
        ));
    }
    task_state_of(conn, team_id, depends_on)?;
    let dup: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM team_task_dependencies WHERE task_id = ?1 AND depends_on = ?2",
            params![task_id, depends_on],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    if dup > 0 {
        return Err(format!("task {task_id} already depends on {depends_on}"));
    }
    if depends_on_transitively(conn, depends_on, task_id, team_id, 0)? {
        return Err(format!(
            "dependency edge {depends_on} -> {task_id} would create a cycle"
        ));
    }
    conn.execute(
        "INSERT INTO team_task_dependencies (task_id, depends_on) VALUES (?1, ?2)",
        params![task_id, depends_on],
    )
    .map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE team_tasks SET updated_at_ms = ?3 WHERE task_id = ?1 AND team_id = ?2",
        params![task_id, team_id, now_ms],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

fn depends_on_transitively(
    conn: &Connection,
    from: &str,
    to: &str,
    team_id: &str,
    depth: u32,
) -> Result<bool, String> {
    if depth > 256 {
        return Err("dependency graph too deep".to_string());
    }
    if from == to {
        return Ok(true);
    }
    let mut stmt = conn
        .prepare("SELECT depends_on FROM team_task_dependencies WHERE task_id = ?1")
        .map_err(|error| error.to_string())?;
    let deps: Vec<String> = stmt
        .query_map([from], |row| row.get(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    for dep in deps {
        let _ = team_id;
        if dep == to || depends_on_transitively(conn, &dep, to, team_id, depth + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn task_attach_artifact(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    content_id: &str,
    media_type: &str,
    now_ms: i64,
) -> Result<(), String> {
    let state = task_state_of(conn, team_id, task_id)?;
    if is_terminal_state(&state) {
        return Err(format!(
            "task {task_id} is terminal; cannot attach artifacts"
        ));
    }
    conn.execute(
        "INSERT INTO team_task_artifacts (task_id, content_id, media_type, added_at_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![task_id, content_id, media_type, now_ms],
    )
    .map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE team_tasks SET updated_at_ms = ?3 WHERE task_id = ?1 AND team_id = ?2",
        params![task_id, team_id, now_ms],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn task_set_acceptance(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    items_json: &str,
    now_ms: i64,
) -> Result<(), String> {
    let state = task_state_of(conn, team_id, task_id)?;
    if is_terminal_state(&state) {
        return Err(format!(
            "task {task_id} is terminal; cannot change acceptance"
        ));
    }
    conn.execute(
        "INSERT INTO team_task_acceptance (task_id, items_json) VALUES (?1, ?2)
         ON CONFLICT(task_id) DO UPDATE SET items_json = excluded.items_json",
        params![task_id, items_json],
    )
    .map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE team_tasks SET updated_at_ms = ?3 WHERE task_id = ?1 AND team_id = ?2",
        params![task_id, team_id, now_ms],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn task_complete(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    owner_member_id: &str,
    result_ref: Option<&str>,
    now_ms: i64,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE team_tasks SET state = ?4, result_ref = ?5, updated_at_ms = ?6
             WHERE task_id = ?1 AND team_id = ?2 AND state = ?3 AND owner_member_id = ?7",
            params![
                task_id,
                team_id,
                TASK_CLAIMED,
                TASK_COMPLETED,
                result_ref,
                now_ms,
                owner_member_id
            ],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!(
            "task {task_id} is not claimed by {owner_member_id}; complete requires the active claim"
        ));
    }
    let mut stmt = conn
        .prepare("SELECT depends_on FROM team_task_dependencies WHERE task_id = ?1")
        .map_err(|error| error.to_string())?;
    let deps: Vec<String> = stmt
        .query_map([task_id], |row| row.get(0))
        .map_err(|error| error.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    for dep in deps {
        let state = task_state_of(conn, team_id, &dep)?;
        if !satisfies_dependency(&state) {
            return Err(format!(
                "task {task_id} cannot complete: dependency {dep} is {state}"
            ));
        }
    }
    Ok(())
}

pub fn task_close(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    now_ms: i64,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE team_tasks SET state = ?4, updated_at_ms = ?5
             WHERE task_id = ?1 AND team_id = ?2 AND state = ?3",
            params![
                task_id,
                team_id,
                TASK_COMPLETED,
                TASK_CLOSED,
                now_ms
            ],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!(
            "task {task_id} is not completed; close requires Completed"
        ));
    }
    Ok(())
}

pub fn task_cancel(
    conn: &Connection,
    team_id: &str,
    task_id: &str,
    reason: &str,
    now_ms: i64,
) -> Result<(), String> {
    let current = task_state_of(conn, team_id, task_id)?;
    if is_terminal_state(&current) {
        return Err(format!("task {task_id} is already {current}"));
    }
    let _ = reason;
    conn.execute(
        "UPDATE team_tasks SET state = ?4, updated_at_ms = ?5
         WHERE task_id = ?1 AND team_id = ?2",
        params![task_id, team_id, TASK_CANCELLED, now_ms],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub const MEMBER_ROLE_LEAD: &str = "lead";
pub const MEMBER_ROLE_TEAMMATE: &str = "teammate";
pub const INTERACTION_POLICY_INTERACTIVE: &str = "interactive";
pub const INTERACTION_POLICY_AUTONOMOUS_SANDBOX: &str = "autonomous_sandbox";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRow {
    pub team_id: String,
    pub lead_member_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct NewTeam<'a> {
    pub team_id: &'a str,
    pub lead_member_id: Option<&'a str>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMemberRow {
    pub member_id: String,
    pub team_id: String,
    pub name: String,
    pub role: String,
    pub interaction_policy: String,
    pub head_session_id: String,
    pub reply_to_member_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct NewTeamMember<'a> {
    pub member_id: &'a str,
    pub team_id: &'a str,
    pub name: &'a str,
    pub role: &'a str,
    pub interaction_policy: &'a str,
    pub head_session_id: &'a str,
    pub reply_to_member_id: Option<&'a str>,
    pub created_at_ms: i64,
}

pub fn team_insert(conn: &Connection, team: &NewTeam<'_>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO teams (team_id, lead_member_id, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?3)",
        params![team.team_id, team.lead_member_id, team.created_at_ms],
    )?;
    Ok(())
}

fn map_team_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TeamRow> {
    Ok(TeamRow {
        team_id: row.get(0)?,
        lead_member_id: row.get(1)?,
        created_at_ms: row.get(2)?,
        updated_at_ms: row.get(3)?,
    })
}

pub fn team_get(conn: &Connection, team_id: &str) -> rusqlite::Result<Option<TeamRow>> {
    conn.query_row(
        "SELECT team_id, lead_member_id, created_at_ms, updated_at_ms
         FROM teams WHERE team_id = ?1",
        [team_id],
        map_team_row,
    )
    .optional()
}

pub fn team_set_lead(
    conn: &Connection,
    team_id: &str,
    lead_member_id: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE teams SET lead_member_id = ?2, updated_at_ms = ?3 WHERE team_id = ?1",
        params![team_id, lead_member_id, now_ms],
    )?;
    Ok(())
}

pub fn team_delete(conn: &Connection, team_id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM teams WHERE team_id = ?1", [team_id])
}

const MEMBER_COLUMNS: &str = "member_id, team_id, name, role, interaction_policy,
    head_session_id, reply_to_member_id, created_at_ms, updated_at_ms";

fn map_member_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TeamMemberRow> {
    Ok(TeamMemberRow {
        member_id: row.get(0)?,
        team_id: row.get(1)?,
        name: row.get(2)?,
        role: row.get(3)?,
        interaction_policy: row.get(4)?,
        head_session_id: row.get(5)?,
        reply_to_member_id: row.get(6)?,
        created_at_ms: row.get(7)?,
        updated_at_ms: row.get(8)?,
    })
}

pub fn member_insert(conn: &Connection, member: &NewTeamMember<'_>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO team_members
            (member_id, team_id, name, role, interaction_policy, head_session_id,
             reply_to_member_id, created_at_ms, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
        params![
            member.member_id,
            member.team_id,
            member.name,
            member.role,
            member.interaction_policy,
            member.head_session_id,
            member.reply_to_member_id,
            member.created_at_ms,
        ],
    )?;
    Ok(())
}

pub fn member_get(
    conn: &Connection,
    team_id: &str,
    member_id: &str,
) -> rusqlite::Result<Option<TeamMemberRow>> {
    conn.query_row(
        &format!("SELECT {MEMBER_COLUMNS} FROM team_members
                  WHERE team_id = ?1 AND member_id = ?2"),
        params![team_id, member_id],
        map_member_row,
    )
    .optional()
}

pub fn member_get_by_name(
    conn: &Connection,
    team_id: &str,
    name: &str,
) -> rusqlite::Result<Option<TeamMemberRow>> {
    conn.query_row(
        &format!("SELECT {MEMBER_COLUMNS} FROM team_members
                  WHERE team_id = ?1 AND name = ?2"),
        params![team_id, name],
        map_member_row,
    )
    .optional()
}

pub fn member_by_head_session(
    conn: &Connection,
    head_session_id: &str,
) -> rusqlite::Result<Option<TeamMemberRow>> {
    conn.query_row(
        &format!("SELECT {MEMBER_COLUMNS} FROM team_members
                  WHERE head_session_id = ?1"),
        [head_session_id],
        map_member_row,
    )
    .optional()
}

pub fn member_list_all(conn: &Connection) -> rusqlite::Result<Vec<TeamMemberRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {MEMBER_COLUMNS} FROM team_members"))?;
    stmt.query_map([], map_member_row)?.collect()
}

pub fn member_list(conn: &Connection, team_id: &str) -> rusqlite::Result<Vec<TeamMemberRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MEMBER_COLUMNS} FROM team_members WHERE team_id = ?1
         ORDER BY created_at_ms, member_id"
    ))?;
    stmt.query_map([team_id], map_member_row)?
        .collect::<Result<Vec<_>, _>>()
}

pub fn member_advance_head(
    conn: &Connection,
    team_id: &str,
    member_id: &str,
    expected_head: &str,
    new_head: &str,
    now_ms: i64,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE team_members SET head_session_id = ?4, updated_at_ms = ?5
             WHERE member_id = ?1 AND team_id = ?2 AND head_session_id = ?3",
            params![member_id, team_id, expected_head, new_head, now_ms],
        )
        .map_err(|error| error.to_string())?;
    if changed == 0 {
        return Err(format!(
            "member {member_id} head session is not {expected_head}; advance requires the current head"
        ));
    }
    Ok(())
}

pub fn member_delete(conn: &Connection, team_id: &str, member_id: &str) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM team_members WHERE member_id = ?1 AND team_id = ?2",
        params![member_id, team_id],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_conn() -> Connection {
        let mut conn = Connection::open_in_memory().expect("in-memory db");
        crate::db::schema::initialize(&mut conn).expect("initialize schema");
        conn.pragma_update(None, "foreign_keys", "ON")
            .expect("enable foreign keys");
        team_insert(
            &conn,
            &NewTeam {
                team_id: "team-1",
                lead_member_id: Some("m-lead"),
                created_at_ms: 0,
            },
        )
        .expect("seed team");
        member_insert(
            &conn,
            &NewTeamMember {
                member_id: "m-lead",
                team_id: "team-1",
                name: "lead",
                role: MEMBER_ROLE_LEAD,
                interaction_policy: INTERACTION_POLICY_INTERACTIVE,
                head_session_id: "ses-lead",
                reply_to_member_id: None,
                created_at_ms: 0,
            },
        )
        .expect("seed lead member");
        member_insert(
            &conn,
            &NewTeamMember {
                member_id: "m-b",
                team_id: "team-1",
                name: "worker",
                role: MEMBER_ROLE_TEAMMATE,
                interaction_policy: INTERACTION_POLICY_AUTONOMOUS_SANDBOX,
                head_session_id: "ses-b",
                reply_to_member_id: Some("m-lead"),
                created_at_ms: 0,
            },
        )
        .expect("seed teammate");
        conn
    }

    fn insert(conn: &Connection, task_id: &str, scopes: &[&str]) {
        task_insert(
            conn,
            &NewTeamTask {
                task_id,
                team_id: "team-1",
                title: task_id,
                description_ref: None,
                write_scopes: &scopes
                    .iter()
                    .map(|scope| scope.to_string())
                    .collect::<Vec<_>>(),
                created_by: "m-lead",
                created_at_ms: 1,
            },
        )
        .expect("insert task");
    }

    #[test]
    fn write_scopes_round_trip_claim_gate_and_reassign() {
        let conn = test_conn();
        insert(&conn, "t-blocked", &["src"]);
        insert(&conn, "t-dep", &[]);

        let row = task_get(&conn, "team-1", "t-blocked").unwrap().unwrap();
        assert_eq!(row.write_scopes, vec!["src".to_string()], "scopes 落库读回");
        let plain = task_get(&conn, "team-1", "t-dep").unwrap().unwrap();
        assert!(plain.write_scopes.is_empty(), "空范围落 NULL 读回空");

        task_add_dependency(&conn, "team-1", "t-blocked", "t-dep", 3).unwrap();
        let error = task_claim(&conn, "team-1", "t-blocked", "m-lead", 4).unwrap_err();
        assert!(error.contains("not ready"), "依赖未达标阻塞认领: {error}");

        task_claim(&conn, "team-1", "t-dep", "m-lead", 5).unwrap();
        task_complete(&conn, "team-1", "t-dep", "m-lead", None, 6).unwrap();
        task_claim(&conn, "team-1", "t-blocked", "m-lead", 7).unwrap();
        let before = task_get(&conn, "team-1", "t-blocked").unwrap().unwrap();
        assert_eq!(before.state, TASK_CLAIMED);

        task_reassign(&conn, "team-1", "t-blocked", "m-b", 7).unwrap();
        let after = task_get(&conn, "team-1", "t-blocked").unwrap().unwrap();
        assert_eq!(after.owner_member_id.as_deref(), Some("m-b"));
        assert!(
            after.claim_epoch > before.claim_epoch,
            "reassign 递增 epoch"
        );
    }

    #[test]
    fn member_head_advance_is_cas_and_team_delete_cascades() {
        let conn = test_conn();
        member_advance_head(&conn, "team-1", "m-lead", "ses-lead", "ses-lead-2", 10).unwrap();
        let error = member_advance_head(&conn, "team-1", "m-lead", "ses-lead", "ses-lead-3", 11)
            .expect_err("过期链头 CAS 必须拒绝");
        assert!(
            error.contains("requires the current head"),
            "CAS 拒绝文案缺失: {error}"
        );
        let lead = member_get(&conn, "team-1", "m-lead").unwrap().unwrap();
        assert_eq!(lead.head_session_id, "ses-lead-2");
        assert_eq!(
            member_by_head_session(&conn, "ses-lead-2")
                .unwrap()
                .expect("链头反查")
                .member_id,
            "m-lead"
        );
        assert_eq!(
            member_get_by_name(&conn, "team-1", "worker")
                .unwrap()
                .expect("队内 name 路由")
                .member_id,
            "m-b"
        );
        assert_eq!(member_list(&conn, "team-1").unwrap().len(), 2);
        insert(&conn, "t-team", &[]);
        team_delete(&conn, "team-1").unwrap();
        assert!(team_get(&conn, "team-1").unwrap().is_none());
        assert!(
            member_list(&conn, "team-1").unwrap().is_empty(),
            "删队必须级联清成员"
        );
        assert!(
            task_get(&conn, "team-1", "t-team").unwrap().is_none(),
            "删队必须级联清任务板"
        );
    }
}
