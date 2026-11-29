//! view 层测试(v4.10 P5-1 重写):V3 快照/翻页/文本回读的最小集成面。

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
        },
    )
    .expect("create session");
}

fn user_block(session_id: &str, turn_id: &str, ord: u64, text: &str) -> db_store::timeline::NewBlock {
    let view = qaqh_ringing_v3::BlockView {
        block_id: qaqh_core_vocab::BlockId::new(format!("blk-{session_id}-{ord}")).unwrap(),
        turn_id: Some(qaqh_core_vocab::TurnId::new(turn_id).unwrap()),
        ord,
        kind: qaqh_ringing_v3::BlockKind::User,
        content: qaqh_core_vocab::ContentRef::Inline {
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
        crate::db::timeline::append_block(conn, &user_block("ses-input", "turn-in", 1, "goal text"))?;
        Ok::<_, DbError>(())
    })
    .expect("seed");
    let text = db
        .read_blocking(|conn| view::turn_input_text(conn, "ses-input", "turn-in"))
        .expect("input text");
    assert_eq!(text, "goal text");
}
