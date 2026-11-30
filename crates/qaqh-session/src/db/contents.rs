
use rusqlite::{Connection, OptionalExtension, params};

pub fn bare_content_id(content_id: &str) -> &str {
    content_id.strip_prefix("sha256:").unwrap_or(content_id)
}

pub fn canonical_content_ref(content_id: &str) -> String {
    format!("sha256:{}", bare_content_id(content_id))
}

pub fn put_session_content(
    conn: &Connection,
    session_id: &str,
    content_id: &str,
    media_type: &str,
    bytes: &[u8],
    truncated: bool,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO session_contents (session_id, content_id, media_type, bytes, truncated)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id, content_id) DO UPDATE SET
             media_type = excluded.media_type,
             bytes = excluded.bytes,
             truncated = excluded.truncated",
        params![
            session_id,
            bare_content_id(content_id),
            media_type,
            bytes,
            truncated
        ],
    )?;
    Ok(())
}

pub fn get_session_content(
    conn: &Connection,
    session_id: &str,
    content_id: &str,
) -> rusqlite::Result<Option<(String, Vec<u8>, bool)>> {

    conn.query_row(
        "SELECT media_type, bytes, truncated FROM session_contents
         WHERE session_id = ?1 AND content_id IN (?2, 'sha256:' || ?2)",
        params![session_id, bare_content_id(content_id)],
        |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0)),
    )
    .optional()
}

pub fn copy_session_content(
    conn: &Connection,
    source_session_id: &str,
    target_session_id: &str,
    content_id: &str,
) -> rusqlite::Result<bool> {
    let Some((media_type, bytes, truncated)) =
        get_session_content(conn, source_session_id, content_id)?
    else {
        return Ok(false);
    };
    put_session_content(
        conn,
        target_session_id,
        content_id,
        &media_type,
        &bytes,
        truncated,
    )?;
    Ok(true)
}

pub fn session_content_owners(
    conn: &Connection,
    content_id: &str,
) -> rusqlite::Result<Vec<String>> {

    let mut statement = conn.prepare(
        "SELECT DISTINCT session_id FROM session_contents
         WHERE content_id IN (?1, 'sha256:' || ?1) ORDER BY session_id",
    )?;
    let rows = statement.query_map([bare_content_id(content_id)], |row| row.get(0))?;
    rows.collect()
}
