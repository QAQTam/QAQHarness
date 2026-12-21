
use std::sync::Arc;
use std::thread;

use qaqh_session::db::{Db, todos};

#[test]
fn concurrent_mutate_todo_never_loses_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Db::open(dir.path().join("qaqh.db")).expect("open db"));

    let workers: Vec<_> = (0..8)
        .map(|worker| {
            let db = Arc::clone(&db);
            thread::spawn(move || {
                for seq in 0..10 {
                    todos::mutate_todo(&db, "S1", move |items, _state| {
                        items.push(todos::TodoRow {
                            todo_id: format!("w{worker}t{seq}"),
                            title: format!("w{worker} task {seq}"),
                            description: String::new(),
                            status: "pending".to_string(),
                            evidence: None,
                        });
                        Ok(())
                    })
                    .expect("mutate");
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("worker");
    }

    let (items, _state) = todos::load_todo(&db, "S1").expect("load").expect("row exists");
    assert_eq!(items.len(), 80, "lost updates detected");
    let mut ids: Vec<_> = items.iter().map(|item| item.todo_id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 80, "duplicate writes detected");
}

#[test]
fn failing_closure_rolls_back_without_touching_stored_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(dir.path().join("qaqh.db")).expect("open db");
    todos::mutate_todo(&db, "S2", |items, _state| {
        items.push(todos::TodoRow {
            todo_id: "keep".to_string(),
            title: "keep".to_string(),
            description: String::new(),
            status: "pending".to_string(),
            evidence: None,
        });
        Ok(())
    })
    .expect("first mutate");

    let error = todos::mutate_todo::<(), _>(&db, "S2", |items, _state| {
        items.push(todos::TodoRow {
            todo_id: "ghost".to_string(),
            title: "ghost".to_string(),
            description: String::new(),
            status: "pending".to_string(),
            evidence: None,
        });
        Err("模型侧错误".to_string())
    })
    .expect_err("failing mutate must not commit");
    assert!(error.to_string().contains("模型侧错误"));
    let (items, _state) = todos::load_todo(&db, "S2").expect("load").expect("row exists");
    assert_eq!(items.len(), 1, "rollback lost or kept the wrong rows");
    assert_eq!(items[0].todo_id, "keep");
}

fn new_session(session_id: &str) -> qaqh_session::db::sessions::NewSession {
    qaqh_session::db::sessions::NewSession {
        session_id: session_id.to_string(),
        parent_session_id: None,
        title: session_id.to_string(),
        title_source: None,
        cwd: None,
        model: None,
        tool_mode: None,
        model_selection: None,
        custom_tools: None,
        frozen_annotation: None,
        ephemeral: false,
        backend_kind: "native".into(),
        acp_agent_id: None,
    }
}

#[test]
fn handoff_successor_inherits_full_unarchived_todos_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(dir.path().join("qaqh.db")).expect("open db");

    db.write_blocking(|conn| {
        qaqh_session::db::sessions::create_session(conn, &new_session("root-open"))?;
        qaqh_session::db::todos::save(
            conn,
            "root-open",
            &[
                todos::TodoRow {
                    todo_id: "01".into(),
                    title: "done step".into(),
                    description: "already finished".into(),
                    status: "completed".into(),
                    evidence: Some("ok".into()),
                },
                todos::TodoRow {
                    todo_id: "02".into(),
                    title: "active step".into(),
                    description: String::new(),
                    status: "in_progress".into(),
                    evidence: None,
                },
            ],
            &todos::TodoStateRow {
                current_id: Some("02".into()),
                archived: false,
                ..Default::default()
            },
        )?;
        let outcome = qaqh_session::db::handoff::create_handoff_successor(
            conn,
            &new_session("succ-open"),
            "root-open",
            "root-open",
        )?;
        assert!(outcome.is_some());

        qaqh_session::db::sessions::create_session(conn, &new_session("root-done"))?;
        qaqh_session::db::todos::save(
            conn,
            "root-done",
            &[todos::TodoRow {
                todo_id: "01".into(),
                title: "old completed".into(),
                description: String::new(),
                status: "completed".into(),
                evidence: Some("done".into()),
            }],
            &todos::TodoStateRow {
                archived: true,
                ..Default::default()
            },
        )?;
        let outcome = qaqh_session::db::handoff::create_handoff_successor(
            conn,
            &new_session("succ-done"),
            "root-done",
            "root-done",
        )?;
        assert!(outcome.is_some());
        Ok::<_, qaqh_session::db::DbError>(())
    })
    .expect("seed handoff");

    let (items, state) = todos::load_todo(&db, "succ-open")
        .expect("load succ-open")
        .expect("unarchived todos must be inherited");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].todo_id, "01");
    assert_eq!(items[0].status, "completed");
    assert_eq!(items[0].evidence.as_deref(), Some("ok"));
    assert_eq!(items[1].todo_id, "02");
    assert_eq!(items[1].status, "in_progress");
    assert_eq!(state.current_id.as_deref(), Some("02"));
    assert!(!state.archived);

    assert!(
        todos::load_todo(&db, "succ-done")
            .expect("load succ-done")
            .is_none(),
        "archived todos must not be inherited"
    );
}
