//! session_contents 领域直查(v4.10 P5-1 自 `store.rs` 领域拆分):内容寻址
//! BLOB 的库内权威形态是**裸 64-hex**,wire 形态 `sha256:<hex>` 只在视图边界组装。

use rusqlite::{Connection, OptionalExtension, params};

/// 库内 canonical 形态:裸 64-hex,不带 `sha256:` 前缀。
///
/// wire 形态 `sha256:<hex>` 只在视图边界组装(见 [`canonical_content_ref`])。
/// 存储层与查询层统一按裸 hex 操作;历史上执行会话终态落库曾把带前缀形态写进
/// 主键,造成读取端永远 404(schema 6→7 迁移归一存量)。
pub fn bare_content_id(content_id: &str) -> &str {
    content_id.strip_prefix("sha256:").unwrap_or(content_id)
}

/// wire 形态 ContentRef 字符串(`sha256:<hex>`);容忍已带前缀的输入。
pub fn canonical_content_ref(content_id: &str) -> String {
    format!("sha256:{}", bare_content_id(content_id))
}

/// Store binary content under the session that owns it. Bodies live in the
/// business database and are removed with their session row.
///
/// `content_id` 一律归一为裸 hex 落库:传入 wire 形态(`sha256:<hex>`)会被剥掉
/// 前缀,防止同一摘要以两种主键形态并存。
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
    // 双形态兜底:查询键为裸 hex,同时兼容历史遗留的带前缀行。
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
    // 双形态兜底:与 get_session_content 一致,裸 hex 键同时匹配历史前缀行;
    // 两行并存时 DISTINCT 保证同一会话只出现一次。
    let mut statement = conn.prepare(
        "SELECT DISTINCT session_id FROM session_contents
         WHERE content_id IN (?1, 'sha256:' || ?1) ORDER BY session_id",
    )?;
    let rows = statement.query_map([bare_content_id(content_id)], |row| row.get(0))?;
    rows.collect()
}
