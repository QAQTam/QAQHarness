//! timeline(blocks)领域直查(v4.10 P5-1 自 `store.rs` 领域拆分)。
//!
//! `payload_json` 存 `qaqh_ringing_v3::BlockView` serde(kind/call_id 是查询用
//! 冗余列);读取侧以 `ord` 列为权威落库序回填。

use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;
use super::util::now_ms;

/// `qaqh_ringing_v3::BlockKind` → blocks.kind 查询列(snake_case)。
pub fn block_kind_column(kind: &qaqh_ringing_v3::BlockKind) -> &'static str {
    match kind {
        qaqh_ringing_v3::BlockKind::User => "user",
        qaqh_ringing_v3::BlockKind::Answer => "answer",
        qaqh_ringing_v3::BlockKind::Reasoning => "reasoning",
        qaqh_ringing_v3::BlockKind::ToolCall => "tool_call",
        qaqh_ringing_v3::BlockKind::ToolResult => "tool_result",
        qaqh_ringing_v3::BlockKind::System => "system",
    }
}

/// 会话内全局块序:同会话所有块按插入次序编号,transcript 分页一次排好。
pub fn next_block_ord(conn: &Connection, session_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(ord), 0) + 1 FROM blocks WHERE session_id = ?1",
        [session_id],
        |row| row.get(0),
    )
}

#[derive(Debug, Clone)]
pub struct NewBlock {
    pub block_id: String,
    pub session_id: String,
    /// 回合内块的归属;会话级块(如压缩摘要)为 None。
    pub turn_id: Option<String>,
    /// blocks.kind 查询列(snake_case;见 [`block_kind_column`])。
    pub kind: String,
    pub text: Option<String>,
    pub call_id: Option<String>,
    /// 完整 `BlockView` 的 serde 形式;kind/call_id 是查询用冗余列。
    pub payload_json: String,
}

pub fn append_block(conn: &mut Connection, block: &NewBlock) -> rusqlite::Result<i64> {
    let ord = next_block_ord(conn, &block.session_id)?;
    conn.execute(
        "INSERT INTO blocks (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            block.block_id,
            block.session_id,
            block.turn_id,
            ord,
            block.kind,
            block.text,
            block.call_id,
            block.payload_json,
            now_ms(),
        ],
    )?;
    Ok(ord)
}

/// transcript 分页:按会话全局块序倒序取一页,正序返回。
pub fn read_transcript_page(
    conn: &Connection,
    session_id: &str,
    before_ord: Option<i64>,
    limit: u32,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND (?2 IS NULL OR ord < ?2)
         ORDER BY ord DESC
         LIMIT ?3",
    )?;
    let mut rows: Vec<BlockRow> = stmt
        .query_map(params![session_id, before_ord, limit], map_block_row)?
        .collect::<Result<_, _>>()?;
    rows.reverse();
    Ok(rows)
}

/// blocks 行 → `BlockRow`;列序与三条 transcript 读口保持一致。
fn map_block_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BlockRow> {
    Ok(BlockRow {
        block_id: row.get(0)?,
        turn_id: row.get(1)?,
        ord: row.get(2)?,
        kind: row.get(3)?,
        text: row.get(4)?,
        call_id: row.get(5)?,
        payload_json: row.get(6)?,
        created_at_ms: row.get(7)?,
    })
}

/// One turn's transcript, ordered by the same session-global block ordinal as bootstrap.
pub fn read_transcript_for_turn(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND turn_id = ?2
         ORDER BY ord ASC",
    )?;
    let rows = stmt.query_map(params![session_id, turn_id], map_block_row)?;
    rows.collect()
}

/// `ord >= from_ord` 的全部块,升序。尾窗回合边界回退后的最终读口。
pub fn read_transcript_from(
    conn: &Connection,
    session_id: &str,
    from_ord: i64,
) -> rusqlite::Result<Vec<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND ord >= ?2
         ORDER BY ord ASC",
    )?;
    let rows = stmt.query_map(params![session_id, from_ord], map_block_row)?;
    rows.collect()
}

/// 会话内是否存在 `ord < before_ord` 的块(尾窗截断探测)。
pub fn has_blocks_before(
    conn: &Connection,
    session_id: &str,
    before_ord: i64,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM blocks WHERE session_id = ?1 AND ord < ?2)",
        params![session_id, before_ord],
        |row| row.get::<_, i64>(0).map(|exists| exists != 0),
    )
}

/// 会话首块 ord;空会话为 None(尾窗完整性判定)。
pub fn min_block_ord(conn: &Connection, session_id: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(ord) FROM blocks WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
    )
}

/// 回合首块 ord(尾窗回合边界回退:截断点所在回合的块必须整回合入窗,
/// 否则首屏出现「无头回合」)。回合无块时为 None。
pub fn min_turn_block_ord(
    conn: &Connection,
    session_id: &str,
    turn_id: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(ord) FROM blocks WHERE session_id = ?1 AND turn_id = ?2",
        params![session_id, turn_id],
        |row| row.get(0),
    )
}

/// 边界之下最近一条压缩块(尾窗头插的 compaction 摘要)。压缩块无回合锚点
/// (`turn_id` NULL),只能按 kind 识别。
pub fn latest_compaction_before(
    conn: &Connection,
    session_id: &str,
    before_ord: i64,
) -> rusqlite::Result<Option<BlockRow>> {
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks
         WHERE session_id = ?1 AND ord < ?2 AND kind = 'compaction'
         ORDER BY ord DESC
         LIMIT 1",
    )?;
    let mut rows = stmt.query_map(params![session_id, before_ord], map_block_row)?;
    rows.next().transpose()
}

#[derive(Debug, Clone)]
pub struct BlockRow {
    pub block_id: String,
    /// 压缩块等无回合锚点的条目为 NULL;读取侧必须容忍。
    pub turn_id: Option<String>,
    pub ord: i64,
    pub kind: String,
    pub text: Option<String>,
    pub call_id: Option<String>,
    pub payload_json: Option<String>,
    pub created_at_ms: i64,
}

/// 撤回(硬截断):删除 `turn_id` **含自身**及其后的全部回合事实,返回被删回合
/// id(按 seq 升序,供事件携带)。
///
/// - **块按 `ord` 截断,不按 turn_id 逐条匹配**:`ord` 是会话内单调追加序,所以
///   回合归属为 NULL 的会话级块(压缩摘要)只要落在截断点之后也一并消失,不会
///   留下「历史已删、摘要还在」的半截事实。
/// - 工具调用/交互/执行会话随行删除:留着它们等于让 bootstrap 快照里的卡片
///   指向一条不存在的历史。
/// - 存在活跃回合(`terminal IS NULL`)时**当场拒绝**——撤回与在飞回合冲突。
///   判据落在写点:owner 泵串行化了本函数与 [`super::turns::start_turn`],
///   所以无竞态;进程重启遗留的活跃回合行由 restart recovery 统一置
///   interrupted,不会永久锁死撤回口。
/// - 只回历史,**不回副作用**:文件改动、执行会话进程、子代理、已通过的审批
///   一律不动;journal 原样保留,要回滚文件另按它走。
/// - 同事务递增 `sessions.timeline_epoch`(v4.10 P5-1 分页 StaleCursor 门禁)。
pub fn truncate_from_turn(
    conn: &mut Connection,
    session_id: &str,
    turn_id: &str,
) -> Result<(Vec<String>, u64), DbError> {
    let tx = conn.transaction()?;
    let Some(target_seq) = tx
        .query_row(
            "SELECT seq FROM turns WHERE turn_id = ?1 AND session_id = ?2",
            params![turn_id, session_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    else {
        return Err(DbError::TurnNotFound {
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
        });
    };
    if let Some(active) = super::turns::active_turn_id(&tx, session_id)? {
        return Err(DbError::TruncateConflict {
            session_id: session_id.to_string(),
            turn_id: active,
        });
    }
    // 被删回合集合:三张子表共用同一条内联子查询,省掉手工拼 IN 列表。
    let doomed = "(SELECT turn_id FROM turns WHERE session_id = ?1 AND seq >= ?2)";
    let removed: Vec<String> = tx
        .prepare(&format!(
            "SELECT turn_id FROM turns WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq"
        ))?
        .query_map(params![session_id, target_seq], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let cutoff: Option<i64> = tx.query_row(
        &format!("SELECT MIN(ord) FROM blocks WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
        |row| row.get(0),
    )?;
    // v4.5.1 任务2:删除三表**之前**收集被撤回合引用的 BLOB 候选(独立子模块)。
    let dangling = super::maintenance::collect_dangling_candidates(&tx, session_id, target_seq)?;
    tx.execute(
        &format!("DELETE FROM tool_calls WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        &format!("DELETE FROM interactions WHERE session_id = ?1 AND turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        &format!("DELETE FROM exec_sessions WHERE session_id = ?1 AND origin_turn_id IN {doomed}"),
        params![session_id, target_seq],
    )?;
    tx.execute(
        "DELETE FROM blocks WHERE session_id = ?1 AND (?2 IS NULL OR ord >= ?2)",
        params![session_id, cutoff],
    )?;
    tx.execute(
        "DELETE FROM turns WHERE session_id = ?1 AND seq >= ?2",
        params![session_id, target_seq],
    )?;
    // v4.5.1 任务2:同事务清理孤儿 BLOB,保留回合共用的 content_id 绝不误删。
    super::maintenance::delete_orphan_session_contents(&tx, session_id, &dangling)?;
    tx.execute(
        "UPDATE sessions SET updated_at_ms = ?2, timeline_epoch = timeline_epoch + 1
         WHERE session_id = ?1",
        params![session_id, now_ms()],
    )?;
    let epoch = tx
        .query_row(
            "SELECT timeline_epoch FROM sessions WHERE session_id = ?1",
            [session_id],
            |row| row.get::<_, i64>(0).map(|epoch| epoch.max(0) as u64),
        )?;
    tx.commit()?;
    Ok((removed, epoch))
}
