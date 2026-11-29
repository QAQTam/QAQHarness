//! ADR-0014 切片G:真 fork——以父会话**已完成回合前缀**种子化子会话日志
//! (v4.10 P5-1 自 `store.rs` 领域拆分;blocks/turns/tool_calls 属 timeline
//! 与回合事实,故落在独立子模块)。
//!
//! 前缀 = seq 序直到首个在飞回合之前的全部回合。前缀内 turns/blocks/
//! tool_calls 整体复制:主键重生成(turn_/block_/call_ + ULID),交叉引用与
//! payload 内的 id 字段同步重写(payload 是唯一权威 timeline,列是查询冗余);
//! content 引用随迁(缺失的历史引用跳过——与父视图同等解析效力)。在飞回合
//! 不复制;会话级块(turn_id=NULL,如压缩摘要)不复制。

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use super::DbError;
use super::timeline::{BlockRow, NewBlock};
use qaqh_ringing_v3::BlockView;

/// 返回种子化的回合数。
pub fn fork_session_prefix(
    conn: &mut Connection,
    parent_session_id: &str,
    child_session_id: &str,
) -> Result<usize, DbError> {
    let mut turn_map: HashMap<String, String> = HashMap::new();

    // 1) turns 前缀读取(父链上首个活跃回合之前的全部终态回合)。
    let prefix: Vec<PrefixTurn> = {
        let mut stmt = conn.prepare(
            "SELECT turn_id, seq, input_id, terminal, started_at_ms, finished_at_ms
             FROM turns WHERE session_id = ?1 ORDER BY seq",
        )?;
        stmt.query_map([parent_session_id], |row| {
            Ok(PrefixTurn {
                turn_id: row.get(0)?,
                seq: row.get(1)?,
                input_id: row.get(2)?,
                terminal: row.get(3)?,
                started_at_ms: row.get(4)?,
                finished_at_ms: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .take_while(|turn| turn.terminal.is_some())
        .collect()
    };
    if prefix.is_empty() {
        return Ok(0);
    }
    for turn in &prefix {
        turn_map.insert(
            turn.turn_id.clone(),
            format!("turn_{}", ulid::Ulid::generate()),
        );
    }

    let mut content_refs: HashSet<String> = HashSet::new();

    // 2) turns:seq/终态/时间戳原样;phase 清空(终态回合无 phase)。
    for turn in &prefix {
        let Some(terminal) = turn.terminal.as_deref() else {
            continue;
        };
        let error_code: Option<String> = conn
            .query_row(
                "SELECT error_code FROM turns WHERE turn_id = ?1",
                [&turn.turn_id],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        let error_message: Option<String> = conn
            .query_row(
                "SELECT error_message FROM turns WHERE turn_id = ?1",
                [&turn.turn_id],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        conn.execute(
            "INSERT INTO turns
                (turn_id, session_id, seq, input_id, phase, terminal, error_code, error_message,
                 started_at_ms, finished_at_ms)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9)",
            params![
                turn_map[&turn.turn_id],
                child_session_id,
                turn.seq,
                turn.input_id,
                terminal,
                error_code,
                error_message,
                turn.started_at_ms,
                turn.finished_at_ms,
            ],
        )?;
    }

    // 3) tool_calls:call_id 重生成,其余列原样(exec/interaction 引用是历史事实)。
    let mut call_map: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT call_id, turn_id, tool_name, args_json, status,
                    exec_session_id, interaction_id, output_text, output_content_id,
                    output_truncated, diff_text, code_delta_blob, metrics_blob, effects_blob,
                    view_postcard, failure_postcard, started_at_ms, finished_at_ms
             FROM tool_calls WHERE session_id = ?1",
        )?;
        struct CallRow {
            call_id: String,
            turn_id: Option<String>,
            tool_name: String,
            args_json: Option<String>,
            status: String,
            exec_session_id: Option<String>,
            interaction_id: Option<String>,
            output_text: Option<String>,
            output_content_id: Option<String>,
            output_truncated: i64,
            diff_text: Option<String>,
            code_delta_blob: Option<Vec<u8>>,
            metrics_blob: Option<Vec<u8>>,
            effects_blob: Option<Vec<u8>>,
            view_postcard: Option<Vec<u8>>,
            failure_postcard: Option<Vec<u8>>,
            started_at_ms: Option<i64>,
            finished_at_ms: Option<i64>,
        }
        let calls: Vec<CallRow> = stmt
            .query_map([parent_session_id], |row| {
                Ok(CallRow {
                    call_id: row.get(0)?,
                    turn_id: row.get(1)?,
                    tool_name: row.get(2)?,
                    args_json: row.get(3)?,
                    status: row.get(4)?,
                    exec_session_id: row.get(5)?,
                    interaction_id: row.get(6)?,
                    output_text: row.get(7)?,
                    output_content_id: row.get(8)?,
                    output_truncated: row.get(9)?,
                    diff_text: row.get(10)?,
                    code_delta_blob: row.get(11)?,
                    metrics_blob: row.get(12)?,
                    effects_blob: row.get(13)?,
                    view_postcard: row.get(14)?,
                    failure_postcard: row.get(15)?,
                    started_at_ms: row.get(16)?,
                    finished_at_ms: row.get(17)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        for call in calls {
            let Some(new_turn) = call.turn_id.as_deref().and_then(|t| turn_map.get(t)) else {
                continue;
            };
            let new_call = format!("call_{}", ulid::Ulid::generate());
            call_map.insert(call.call_id.clone(), new_call.clone());
            if let Some(content_id) = &call.output_content_id {
                content_refs.insert(content_id.clone());
            }
            conn.execute(
                "INSERT INTO tool_calls
                    (call_id, session_id, turn_id, tool_name, args_json, status,
                     exec_session_id, interaction_id, output_text, output_content_id,
                     output_truncated, diff_text, code_delta_blob, metrics_blob, effects_blob,
                     view_postcard, failure_postcard, started_at_ms, finished_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    new_call,
                    child_session_id,
                    new_turn,
                    call.tool_name,
                    call.args_json,
                    call.status,
                    call.exec_session_id,
                    call.interaction_id,
                    call.output_text,
                    call.output_content_id,
                    call.output_truncated,
                    call.diff_text,
                    call.code_delta_blob,
                    call.metrics_blob,
                    call.effects_blob,
                    call.view_postcard,
                    call.failure_postcard,
                    call.started_at_ms,
                    call.finished_at_ms,
                ],
            )?;
        }
    }

    // 4) blocks:payload 内 id 字段同步重写;ord 在子日志从 1 重排。
    let mut stmt = conn.prepare(
        "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
         FROM blocks WHERE session_id = ?1 ORDER BY ord",
    )?;
    let blocks: Vec<BlockRow> = stmt
        .query_map([parent_session_id], |row| {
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
        })?
        .collect::<Result<_, _>>()?;
    let mut ord = 0i64;
    for block in blocks {
        let Some(new_turn) = block.turn_id.as_deref().and_then(|t| turn_map.get(t)) else {
            continue;
        };
        let new_block = format!("block_{}", ulid::Ulid::generate());
        let payload = block.payload_json.as_deref().ok_or_else(|| {
            DbError::Corrupt(format!("block {} has no payload_json", block.block_id))
        })?;
        let mut view: BlockView = serde_json::from_str(payload)
            .map_err(|error| DbError::Corrupt(format!("block {}: {error}", block.block_id)))?;
        view.block_id = qaqh_core_vocab::BlockId::new(new_block.clone())
            .map_err(|error| DbError::Corrupt(format!("fork block id: {error}")))?;
        let mapped_turn = qaqh_core_vocab::TurnId::new(new_turn.clone())
            .map_err(|error| DbError::Corrupt(format!("fork turn id: {error}")))?;
        view.turn_id = Some(mapped_turn);
        view.ord = ord.max(0) as u64;
        if let Some(call_id) = block.call_id.as_deref() {
            let mapped_call = call_map
                .get(call_id)
                .cloned()
                .ok_or_else(|| DbError::Corrupt(format!("fork: call {call_id} outside prefix")))?;
            view.tool_call_id = Some(
                qaqh_core_vocab::ToolCallId::new(mapped_call)
                    .map_err(|error| DbError::Corrupt(format!("fork call id: {error}")))?,
            );
        }
        let payload_json = serde_json::to_string(&view)
            .map_err(|error| DbError::Corrupt(format!("fork payload serialize: {error}")))?;
        ord += 1;
        let row = NewBlock {
            block_id: new_block,
            session_id: child_session_id.to_string(),
            turn_id: Some(new_turn.clone()),
            kind: block.kind.clone(),
            text: block.text.clone(),
            call_id: view.tool_call_id.as_ref().map(|id| id.as_str().to_string()),
            payload_json,
        };
        conn.execute(
            "INSERT INTO blocks
                (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                row.block_id,
                row.session_id,
                row.turn_id,
                ord,
                row.kind,
                row.text,
                row.call_id,
                row.payload_json,
                block.created_at_ms,
            ],
        )?;
    }

    // 5) content 引用随迁:缺失的历史引用跳过(父视图同样解析不出)。
    for content_id in &content_refs {
        super::copy_session_content(conn, parent_session_id, child_session_id, content_id)?;
    }
    Ok(prefix.len())
}

struct PrefixTurn {
    turn_id: String,
    seq: i64,
    input_id: Option<String>,
    terminal: Option<String>,
    started_at_ms: i64,
    finished_at_ms: Option<i64>,
}
