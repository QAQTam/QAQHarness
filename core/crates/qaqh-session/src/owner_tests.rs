
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use qaqh_protocol::SessionId;
use qaqh_protocol::SessionEvent;

use crate::db::{self as db_store, Db, DbError};
use crate::owner::OwnerDirectory;

fn open_directory() -> (tempfile::TempDir, OwnerDirectory) {
    let dir = tempfile::tempdir().expect("tempdir");
    let directory = OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open directory");
    (dir, directory)
}

#[test]
fn legacy_schema_13_is_rejected_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("qaqh.db");
    {
        let conn = rusqlite::Connection::open(&path).expect("open raw legacy db");
        conn.execute_batch(
            "CREATE TABLE schema_version (version INTEGER NOT NULL);
             INSERT INTO schema_version (version) VALUES (13);
             CREATE TABLE sessions (session_id TEXT PRIMARY KEY);
             CREATE TABLE tool_calls (call_id TEXT PRIMARY KEY, state_json TEXT NOT NULL, state_kind TEXT NOT NULL);",
        )
        .expect("seed legacy schema 13");
    }
    let error = match OwnerDirectory::open(&path) {
        Err(error) => error,
        Ok(_) => panic!("legacy schema 13 must be rejected fail-closed"),
    };
    match error {
        DbError::UnsupportedSchema { found, expected } => {
            assert_eq!(found, 13);
            assert_eq!(expected, db_store::schema::SCHEMA_VERSION);
        }
        other => panic!("expected UnsupportedSchema, got: {other:?}"),
    }

    let conn = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("reopen read-only");
    let version: u32 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |row| row.get(0))
        .expect("read version");
    assert_eq!(version, 13, "fail-closed 打开不得触碰版本位");
}

fn seed_tool_call(
    conn: &mut rusqlite::Connection,
    session_id: &str,
    turn_id: &str,
    call_id: &str,
    view: Option<qaqh_protocol::ToolArtifactView>,
    failure: Option<qaqh_protocol::ToolFailureView>,
) {

    db_store::sessions::ensure_session(conn, session_id, None, false).expect("ensure session");
    db_store::turns::start_turn(conn, turn_id, session_id, None).expect("start turn");
    db_store::turns::finish_turn(
        conn,
        turn_id,
        &qaqh_protocol::TurnTerminal::Completed,
        None,
    )
    .expect("finish turn");
    db_store::tool_calls::finish_tool_call(
        conn,
        &db_store::tool_calls::ToolCallFinish {
            call_id: call_id.to_string(),
            session_id: session_id.to_string(),
            turn_id: turn_id.to_string(),
            tool_name: "write".to_string(),
            args_json: Some(r#"{"path":"a.rs"}"#.to_string()),
            status: if failure.is_some() { "failed" } else { "succeeded" },
            exec_session_id: None,
            interaction_id: None,
            output_text: Some("done".to_string()),
            output_content_id: None,
            output_truncated: false,
            diff_text: Some("@@ -1 +1 @@\n".to_string()),
            code_delta: Some(qaqh_protocol::CodeDeltaView {
                lines_added: 3,
                lines_removed: 1,
                files_created: 0,
                files_deleted: 0,
                file: Some("a.rs".to_string()),
            }),
            metrics: None,
            effects: Vec::new(),
            view,
            failure,
        },
    )
    .expect("finish tool call");
    let block = qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new(format!("blk-{call_id}")).expect("block id"),
        turn_id: Some(qaqh_protocol::TurnId::new(turn_id).expect("turn id")),
        ord: 0,
        kind: qaqh_protocol::BlockKind::ToolCall,
        content: qaqh_protocol::ContentRef::Inline {
            text: String::new(),
        },
        tool_call_id: Some(qaqh_protocol::ToolCallId::new(call_id).expect("call id")),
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
    db_store::timeline::append_block(
        conn,
        &db_store::timeline::NewBlock {
            block_id: block.block_id.as_str().to_string(),
            session_id: session_id.to_string(),
            turn_id: Some(turn_id.to_string()),
            kind: "tool_call".to_string(),
            text: None,
            call_id: Some(call_id.to_string()),
            payload_json: serde_json::to_string(&block).expect("serialize block"),
        },
    )
    .expect("append tool call block");
}

#[test]
fn tool_call_view_and_failure_roundtrip_through_sqlite_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("qaqh.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open");
        crate::db::schema::initialize(&mut conn).expect("init schema 20");
        seed_tool_call(
            &mut conn,
            "ses-vw",
            "turn-vw-1",
            "call-vw-ok",
            Some(qaqh_protocol::ToolArtifactView::FileMutation {
                path: "src/lib.rs".to_string(),
                op: qaqh_protocol::ToolFileOp::Updated,
                lines_added: 42,
                lines_removed: 7,
                diff: qaqh_protocol::ContentRef::Inline {
                    text: "@@ -1,7 +1,42 @@".to_string(),
                },
                pending_id: None,
            }),
            None,
        );
        seed_tool_call(
            &mut conn,
            "ses-vw",
            "turn-vw-2",
            "call-vw-denied",
            None,
            Some(qaqh_protocol::ToolFailureView {
                stage: "policy".to_string(),
                code: "permission_denied".to_string(),
                retryable: false,
                summary: "denied by permission policy".to_string(),
                recovery_hint: Some("ask the user to approve".to_string()),
            }),
        );
    }
    let db = Db::open(&path).expect("reopen");
    let snapshot = db
        .read_blocking(|conn| {
            db_store::view::load_session_snapshot(conn, "ses-vw", u32::MAX)
        })
        .expect("snapshot");
    let call_ok = snapshot
        .tool_calls
        .iter()
        .find(|call| call.tool_call_id.as_str() == "call-vw-ok")
        .expect("succeeded call present");
    let qaqh_protocol::ToolArtifactView::FileMutation {
        path,
        op,
        lines_added,
        lines_removed,
        diff,
        pending_id,
    } = call_ok
        .view
        .as_ref()
        .expect("view survived the sqlite roundtrip")
    else {
        panic!("expected FileMutation view");
    };
    assert_eq!(path, "src/lib.rs");
    assert!(matches!(op, qaqh_protocol::ToolFileOp::Updated));
    assert_eq!(*lines_added, 42);
    assert_eq!(*lines_removed, 7);
    assert_eq!(
        diff,
        &qaqh_protocol::ContentRef::Inline {
            text: "@@ -1,7 +1,42 @@".to_string()
        }
    );
    assert!(pending_id.is_none());
    assert!(matches!(
        call_ok.code_delta,
        Some(qaqh_protocol::CodeDeltaView { .. })
    ));

    let call_denied = snapshot
        .tool_calls
        .iter()
        .find(|call| call.tool_call_id.as_str() == "call-vw-denied")
        .expect("failed call present");
    let failure = call_denied.failure.as_ref().expect("failure survived");
    assert_eq!(failure.stage, "policy");
    assert_eq!(failure.code, "permission_denied");
    assert!(!failure.retryable);
    assert_eq!(failure.summary, "denied by permission policy");
    assert!(matches!(call_denied.status, qaqh_protocol::ToolCallStatus::Failed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn owner_attach_after_is_atomic_with_v3_events() {
    let (_dir, directory) = open_directory();
    directory.ensure_session("ses-attach", None, false).expect("business row");
    let owner = directory.get_or_create("ses-attach");

    owner.publish(delta_event(0));
    owner.publish(tool_event(0));
    owner.flush().await.expect("flush barrier");

    let (replay_seqs, mut rx) = {
        let attach = owner.attach_after(Some(0));
        assert!(!attach.replay.gap, "fresh owner must not report gap");
        let seqs: Vec<u64> = attach
            .replay
            .frames
            .iter()
            .map(|frame| frame.meta.seq)
            .collect();
        (seqs, attach.receiver)
    };

    let owner_a = Arc::clone(&owner);
    let owner_b = Arc::clone(&owner);
    let tasks = [
        tokio::spawn(async move {
            for index in 0..32u64 {
                owner_a.publish(delta_event(index));
            }
        }),
        tokio::spawn(async move {
            for index in 0..32u64 {
                owner_b.publish(tool_event(index));
            }
        }),
    ];
    for task in tasks {
        task.await.expect("publish task");
    }
    owner.flush().await.expect("flush barrier");

    let mut seen = Vec::new();
    seen.extend(replay_seqs);
    let expected_total = 66;
    while seen.len() < expected_total {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("stream alive")
            .expect("frame");
        seen.push(frame.meta.seq);
    }
    for pair in seen.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "seq must be strictly consecutive: {pair:?}"
        );
    }
    assert_eq!(seen.first().copied(), Some(1), "attach 从 1 补发");
}

fn delta_event(index: u64) -> SessionEvent {
    SessionEvent::AnswerDelta {
        session_id: SessionId::new("ses-attach").expect("session id"),
        block_id: qaqh_protocol::BlockId::new(format!("blk-attach-{index}")).expect("block id"),
        text: format!("delta {index}"),
    }
}

fn tool_event(index: u64) -> SessionEvent {
    SessionEvent::ToolCallUpdated {
        session_id: SessionId::new("ses-attach").expect("session id"),
        call: Box::new(qaqh_protocol::ToolCallView {
            tool_call_id: qaqh_protocol::ToolCallId::new(format!("call-attach-{index}"))
                .expect("call id"),
            turn_id: None,
            tool_name: "read".to_string(),
            brief: None,
            status: qaqh_protocol::ToolCallStatus::Running,
            started_at_ms: index,
            finished_at_ms: None,
            args: None,
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            exec_session_id: None,
            interaction_id: None,
            effects: Vec::new(),
            view: None,
            failure: None,
        }),
    }
}

#[tokio::test]
async fn backward_pagination_rejects_stale_timeline_epoch() {
    let (_dir, directory) = open_directory();
    directory.ensure_session("ses-epoch", None, false).expect("business row");
    let owner = directory.get_or_create("ses-epoch");
    owner
        .start_turn("turn-epoch-1", None)
        .await
        .expect("start turn");
    owner
        .append_block(user_block("turn-epoch-1", 1))
        .await
        .expect("append block");
    owner
        .finish_turn(
            "turn-epoch-1",
            qaqh_protocol::TurnTerminal::Completed,
            None,
        )
        .await
        .expect("finish turn");
    owner.flush().await.expect("flush");

    let snapshot = owner.snapshot().await.expect("snapshot");
    let epoch_v1 = snapshot.timeline_epoch;
    assert_eq!(epoch_v1, 0, "fresh session epoch");
    assert!(!snapshot.tail_blocks.is_empty(), "block visible");

    owner
        .truncate_from_turn("turn-epoch-1")
        .await
        .expect("truncate");
    owner.flush().await.expect("flush");

    let snapshot = owner.snapshot().await.expect("snapshot after truncate");
    let epoch_v2 = snapshot.timeline_epoch;
    assert!(epoch_v2 > epoch_v1, "truncate must advance the epoch");

    let stale = owner
        .transcript_page(0, 32, epoch_v1)
        .await
        .expect_err("stale cursor must be rejected");
    match stale {
        DbError::StaleCursor { expected, found } => {
            assert_eq!(expected, epoch_v2);
            assert_eq!(found, epoch_v1);
        }
        other => panic!("expected StaleCursor, got: {other:?}"),
    }

    owner
        .transcript_page(0, 32, epoch_v2)
        .await
        .expect("fresh cursor accepted");
}

fn user_block(turn_id: &str, ord: u64) -> qaqh_protocol::BlockView {
    qaqh_protocol::BlockView {
        block_id: qaqh_protocol::BlockId::new(format!("blk-{turn_id}")).expect("block id"),
        turn_id: Some(qaqh_protocol::TurnId::new(turn_id).expect("turn id")),
        ord,
        kind: qaqh_protocol::BlockKind::User,
        content: qaqh_protocol::ContentRef::Inline {
            text: "hello".to_string(),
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
    }
}

#[tokio::test]
async fn seq_watermark_is_monotonic_across_attach() {
    let (_dir, directory) = open_directory();
    let owner = directory.get_or_create("ses-watermark");
    owner.publish(delta_event(0));
    owner.publish(delta_event(1));
    owner.flush().await.expect("flush");
    let before = owner.current_seq();
    let attach = owner.attach_after(Some(0));
    assert_eq!(attach.replay.frames.len(), 2, "replay covers seq >= 1");
    assert_eq!(attach.replay.watermark, Some(before));
    assert_eq!(attach.attach_seq, before);
    assert_eq!(owner.current_seq(), before, "attach 不消耗水位");
}
