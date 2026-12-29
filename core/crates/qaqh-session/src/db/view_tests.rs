#![allow(clippy::unwrap_used)]

use super::*;
use crate::db as db_store;
use crate::db::Db;

fn open_db() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(dir.path().join("qaqh.db")).expect("open");
    (dir, db)
}

fn seed_session(conn: &mut rusqlite::Connection, session_id: &str) {
    db_store::sessions::create_session(
        conn,
        &db_store::sessions::NewSession {
            session_id: session_id.to_string(),
            parent_session_id: None,
            title: "投影测试".to_string(),
            title_source: Some("user".to_string()),
            cwd: None,
            model: None,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        },
    )
    .expect("create session");
}

fn user_block(
    session_id: &str,
    turn_id: &str,
    ord: u64,
    text: &str,
) -> db_store::timeline::NewBlock {
    let view = qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new(format!("blk-{session_id}-{ord}")).unwrap(),
        turn_id: Some(qaqh_protocol::TurnId::new(turn_id).unwrap()),
        ord,
        kind: qaqh_protocol::BlockKind::User,
        content: qaqh_protocol::ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: 0,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    };
    db_store::timeline::NewBlock {
        block_id: view.block_id.as_str().to_string(),
        session_id: session_id.to_string(),
        turn_id: Some(turn_id.to_string()),
        kind: "user".to_string(),
        text: None,
        call_id: None,
        payload_json: serde_json::to_string(&view).unwrap(),
    }
}

#[test]
fn missing_session_snapshot_fails_closed() {
    let (_dir, db) = open_db();
    let error = db
        .read_blocking(|conn| view::load_session_snapshot(conn, "ses-none", 64))
        .expect_err("missing session");
    assert!(matches!(error, DbError::SessionNotFound { .. }));
}

#[test]
fn transcript_page_returns_blocks_in_ord_order() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-page");
        crate::db::turns::start_turn(conn, "turn-1", "ses-page", None)?;
        for ord in 1..=5u64 {
            crate::db::timeline::append_block(conn, &user_block("ses-page", "turn-1", ord, "x"))?;
        }
        Ok::<_, DbError>(())
    })
    .expect("seed");
    let page = db
        .read_blocking(|conn| view::transcript_page(conn, "ses-page", 0, 3, 0))
        .expect("page");
    assert_eq!(page.blocks.len(), 3);
    assert_eq!(page.blocks[0].ord, 3, "第一页从最新往前取");
    assert_eq!(page.blocks[2].ord, 5);
    assert_eq!(page.next_before_ord, Some(3), "仍有更早块 → 给出下一页游标");
    assert_eq!(page.timeline_epoch, 0);

    let page = db
        .read_blocking(|conn| view::transcript_page(conn, "ses-page", 0, 2, 0))
        .expect("page");
    assert_eq!(page.next_before_ord, Some(4), "未取满时给出下一页游标");
}

#[test]
fn turn_input_text_reads_user_block_payload() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-input");
        crate::db::turns::start_turn(conn, "turn-in", "ses-input", None)?;
        crate::db::timeline::append_block(
            conn,
            &user_block("ses-input", "turn-in", 1, "goal text"),
        )?;
        Ok::<_, DbError>(())
    })
    .expect("seed");
    let text = db
        .read_blocking(|conn| view::turn_input_text(conn, "ses-input", "turn-in"))
        .expect("input text");
    assert_eq!(text, "goal text");
}

fn tool_call_block(
    session_id: &str,
    turn_id: &str,
    ord: u64,
    call_id: &str,
) -> db_store::timeline::NewBlock {
    let view = qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new(format!("blk-{session_id}-{ord}")).unwrap(),
        turn_id: Some(qaqh_protocol::TurnId::new(turn_id).unwrap()),
        ord,
        kind: qaqh_protocol::BlockKind::ToolCall,
        content: qaqh_protocol::ContentRef::Inline {
            text: String::new(),
        },
        tool_call_id: Some(qaqh_protocol::ToolCallId::new(call_id).unwrap()),
        created_at_ms: 0,
        actor: None,
        purpose: None,
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    };
    db_store::timeline::NewBlock {
        block_id: view.block_id.as_str().to_string(),
        session_id: session_id.to_string(),
        turn_id: Some(turn_id.to_string()),
        kind: "tool_call".to_string(),
        text: None,
        call_id: Some(call_id.to_string()),
        payload_json: serde_json::to_string(&view).unwrap(),
    }
}

fn seed_tool_call(
    conn: &mut rusqlite::Connection,
    session_id: &str,
    turn_id: &str,
    call_id: &str,
    status: &'static str,
    started_at_ms: i64,
) {
    db_store::tool_calls::upsert_tool_call(
        conn,
        &db_store::tool_calls::ToolCallUpsert {
            call_id: call_id.to_string(),
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
            tool_name: "exec_command".to_string(),
            args_json: Some(format!(r#"{{"cmd":"echo {call_id}"}}"#)),
            status,
        },
    )
    .expect("upsert tool call");
    conn.execute(
        "UPDATE tool_calls SET started_at_ms = ?2 WHERE call_id = ?1",
        rusqlite::params![call_id, started_at_ms],
    )
    .expect("set started_at_ms");
}

#[test]
fn snapshot_tool_calls_scoped_to_tail_blocks_plus_unfinished_in_order() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-snap-tools");
        crate::db::turns::start_turn(conn, "turn-1", "ses-snap-tools", None)?;
        seed_tool_call(conn, "ses-snap-tools", "turn-1", "call-1", "succeeded", 100);
        seed_tool_call(conn, "ses-snap-tools", "turn-1", "call-2", "succeeded", 200);
        seed_tool_call(conn, "ses-snap-tools", "turn-1", "call-3", "succeeded", 300);
        seed_tool_call(conn, "ses-snap-tools", "turn-1", "call-4", "running", 400);
        for (ord, call_id) in [(1, "call-1"), (2, "call-2"), (3, "call-3")] {
            crate::db::timeline::append_block(
                conn,
                &tool_call_block("ses-snap-tools", "turn-1", ord, call_id),
            )?;
        }
        Ok::<_, DbError>(())
    })
    .expect("seed");

    let snapshot = db
        .read_blocking(|conn| view::load_session_snapshot(conn, "ses-snap-tools", 2))
        .expect("snapshot");
    let block_calls: Vec<&str> = snapshot
        .tail_blocks
        .iter()
        .filter_map(|b| b.tool_call_id.as_ref().map(|id| id.as_str()))
        .collect();
    assert_eq!(block_calls, vec!["call-2", "call-3"]);

    let tool_ids: Vec<&str> = snapshot
        .tool_calls
        .iter()
        .map(|call| call.tool_call_id.as_str())
        .collect();
    assert_eq!(
        tool_ids,
        vec!["call-2", "call-3", "call-4"],
        "快照 tool_calls 只能包含尾窗引用的工具 + 仍在运行的未终态工具，且必须按正序返回，不得把窗外历史 call-1 倒序带回"
    );
}

#[test]
fn transcript_page_tool_calls_scoped_to_page_blocks_only() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-page-tools");
        crate::db::turns::start_turn(conn, "turn-1", "ses-page-tools", None)?;
        for (idx, call_id) in ["call-1", "call-2", "call-3", "call-4"].iter().enumerate() {
            seed_tool_call(
                conn,
                "ses-page-tools",
                "turn-1",
                call_id,
                "succeeded",
                (idx as i64 + 1) * 100,
            );
            crate::db::timeline::append_block(
                conn,
                &tool_call_block("ses-page-tools", "turn-1", idx as u64 + 1, call_id),
            )?;
        }
        Ok::<_, DbError>(())
    })
    .expect("seed");

    let page = db
        .read_blocking(|conn| view::transcript_page(conn, "ses-page-tools", 0, 2, 0))
        .expect("page");
    let tool_ids: Vec<&str> = page
        .tool_calls
        .iter()
        .map(|call| call.tool_call_id.as_str())
        .collect();
    assert_eq!(
        tool_ids,
        vec!["call-3", "call-4"],
        "分页 tool_calls 只能包含本页 blocks 实际引用的工具，不得把同 turn 窗外未加载的 call-1/call-2 提前泄出"
    );
}

#[test]
fn tool_call_description_persists_from_args_and_projects_into_view() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-desc");
        crate::db::turns::start_turn(conn, "turn-1", "ses-desc", None)?;
        db_store::tool_calls::upsert_tool_call(
            conn,
            &db_store::tool_calls::ToolCallUpsert {
                call_id: "call-desc".to_string(),
                session_id: "ses-desc".to_string(),
                turn_id: "turn-1".to_string(),
                tool_name: "read".to_string(),
                args_json: Some(r#"{"path":"a.rs","description":"读取主模块入口"}"#.to_string()),
                status: "running",
            },
        )?;
        Ok::<_, DbError>(())
    })
    .expect("seed description");

    let row = db
        .read_blocking(|conn| db_store::tool_calls::tool_call_by_id(conn, "call-desc"))
        .expect("read row")
        .expect("row exists");
    assert_eq!(row.description.as_deref(), Some("读取主模块入口"));

    let view = db
        .read_blocking(|conn| crate::db::projection::tool_call_view(conn, &row))
        .expect("project view");
    assert_eq!(view.description.as_deref(), Some("读取主模块入口"));
}

#[test]
fn turn_tool_call_trace_excludes_results_and_orders_by_start() {
    let (_dir, db) = open_db();
    db.write_blocking(|conn| {
        seed_session(conn, "ses-trace");
        crate::db::turns::start_turn(conn, "turn-t", "ses-trace", None)?;
        db_store::tool_calls::upsert_tool_call(
            conn,
            &db_store::tool_calls::ToolCallUpsert {
                call_id: "call-1".to_string(),
                session_id: "ses-trace".to_string(),
                turn_id: "turn-t".to_string(),
                tool_name: "read".to_string(),
                args_json: Some(r#"{"path":"src/lib.rs"}"#.to_string()),
                status: "succeeded",
            },
        )?;
        db_store::tool_calls::finish_tool_call(
            conn,
            &db_store::tool_calls::ToolCallFinish {
                call_id: "call-1".to_string(),
                session_id: "ses-trace".to_string(),
                turn_id: "turn-t".to_string(),
                tool_name: "read".to_string(),
                args_json: Some(r#"{"path":"src/lib.rs"}"#.to_string()),
                status: "succeeded",
                exec_session_id: None,
                interaction_id: None,
                output_text: Some("SECRET-RESULT-PAYLOAD".to_string()),
                output_content_id: None,
                output_truncated: false,
                diff_text: None,
                code_delta: None,
                metrics: None,
                effects: Vec::new(),
                view: None,
                failure: None,
            },
        )?;
        db_store::tool_calls::upsert_tool_call(
            conn,
            &db_store::tool_calls::ToolCallUpsert {
                call_id: "call-2".to_string(),
                session_id: "ses-trace".to_string(),
                turn_id: "turn-t".to_string(),
                tool_name: "write".to_string(),
                args_json: Some(r#"{"path":"src/out.rs"}"#.to_string()),
                status: "failed",
            },
        )?;
        crate::db::turns::start_turn(conn, "turn-other", "ses-trace", None)?;
        db_store::tool_calls::upsert_tool_call(
            conn,
            &db_store::tool_calls::ToolCallUpsert {
                call_id: "call-other".to_string(),
                session_id: "ses-trace".to_string(),
                turn_id: "turn-other".to_string(),
                tool_name: "exec_command".to_string(),
                args_json: Some(r#"{"cmd":"ignored"}"#.to_string()),
                status: "succeeded",
            },
        )?;
        Ok::<_, DbError>(())
    })
    .expect("seed trace");

    let trace = db
        .read_blocking(|conn| view::turn_tool_call_trace(conn, "ses-trace", "turn-t"))
        .expect("read trace");
    assert_eq!(
        trace,
        vec![
            view::TurnToolCallTraceEntry {
                tool_name: "read".to_string(),
                status: "succeeded".to_string(),
                args_json: Some(r#"{"path":"src/lib.rs"}"#.to_string()),
            },
            view::TurnToolCallTraceEntry {
                tool_name: "write".to_string(),
                status: "failed".to_string(),
                args_json: Some(r#"{"path":"src/out.rs"}"#.to_string()),
            },
        ]
    );
}
