use std::sync::{Arc, Barrier, Mutex};

use super::{AdmitError, AdmitOutcome, PendingCommandStore, RECEIPT_POLICY};
use crate::ringing_state::pending_store::receipts;
use crate::ringing_state::receipt::CommandReceiptState;
use qaqh_session::db::Db;
use rusqlite::OptionalExtension;

const COMMAND: &str = "92455601-b53a-4f25-8df5-94124676055b";
const OWNER: &str = "lease-original";
const FINGERPRINT: &str = "payload-and-guards-hash";

fn store_on(db: &Arc<Db>) -> PendingCommandStore {
    PendingCommandStore::new(Arc::clone(db))
}

fn new_store() -> (tempfile::TempDir, Arc<Db>, PendingCommandStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Db::open(dir.path().join("qaqh.db")).expect("open db"));
    let store = store_on(&db);
    (dir, db, store)
}

/// 一次完整写命令：受理 + 回执落盘。返回是否首次受理（false = 命中重放）。
fn admit_and_persist(store: &mut PendingCommandStore, command_id: &str, reply: &[u8]) -> bool {
    match store
        .admit(command_id, FINGERPRINT, OWNER)
        .expect("matching owner and payload")
    {
        AdmitOutcome::Admitted => {
            store
                .mark_terminal_reply(command_id, reply)
                .expect("persist terminal reply");
            true
        }
        AdmitOutcome::Replay(existing) => {
            assert_eq!(existing.reply, reply, "重放必须逐字节还原首次回执");
            false
        }
    }
}

fn row_state(db: &Arc<Db>, command_id: &str) -> Option<String> {
    let command_id = command_id.to_string();
    db.read_blocking(move |conn| {
        conn.query_row(
            "SELECT state FROM command_receipts WHERE command_id = ?1",
            [&command_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
    })
    .expect("read state")
}

fn seed_row(db: &Arc<Db>, command_id: &str, accepted_at_ms: i64, state: &str, reply: Option<&[u8]>) {
    let row = receipts::ReceiptRow {
        command_id: command_id.to_string(),
        fingerprint: FINGERPRINT.to_string(),
        client_session_id: Some(OWNER.to_string()),
        state: state.to_string(),
        sync_reply: reply.map(|bytes| bytes.to_vec()),
        accepted_at_ms,
    };
    db.write_blocking(move |conn| receipts::upsert(conn, &row))
        .expect("seed row");
}

fn sample_reply() -> Vec<u8> {
    postcard::to_allocvec(&qaqh_protocol::ControlReply {
        command_id: COMMAND.to_string(),
        response: qaqh_protocol::ControlResponse::System(qaqh_protocol::SystemResponse::Health {
            uptime_ms: 1,
            peers: 1,
        }),
    })
    .expect("encode control reply")
}

#[test]
fn receipt_policy_is_machine_readable_and_matches_store_defaults() {
    assert_eq!(
        serde_json::to_value(RECEIPT_POLICY).unwrap(),
        serde_json::json!({
            "ttl_secs": 300,
            "max_entries": 4096,
            "owner_scope": "identity_instance_key",
            "id_scope": "store",
            "persistence": "best_effort"
        })
    );
}

#[test]
fn concurrent_same_id_has_one_admission_and_the_rest_are_unknown() {
    let (_dir, _db, store) = new_store();
    let store = Arc::new(Mutex::new(store));
    let start = Arc::new(Barrier::new(16));
    let results = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..16)
            .map(|_| {
                let store = Arc::clone(&store);
                let start = Arc::clone(&start);
                scope.spawn(move || {
                    start.wait();
                    store.lock().unwrap().admit(COMMAND, FINGERPRINT, OWNER)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Ok(AdmitOutcome::Admitted)))
            .count(),
        1,
        "only the successful admission may dispatch"
    );
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(AdmitError::Unknown)))
            .count(),
        15,
        "in-flight duplicate must be refused, never redispatched"
    );
}

#[test]
fn concurrent_conflicting_payloads_cannot_both_admit_same_id() {
    let (_dir, _db, store) = new_store();
    let store = Arc::new(Mutex::new(store));
    let result = store.lock().unwrap().admit(COMMAND, "payload-a", OWNER);
    assert!(matches!(result, Ok(AdmitOutcome::Admitted)));
    let conflict = store.lock().unwrap().admit(COMMAND, "payload-b", OWNER);
    assert_eq!(conflict, Err(AdmitError::Mismatch));
}

#[test]
fn lost_ack_keeps_nonterminal_receipt_unknown() {
    let (_dir, db, mut store) = new_store();
    assert!(matches!(
        store.admit(COMMAND, FINGERPRINT, OWNER).expect("first admit"),
        AdmitOutcome::Admitted
    ));
    assert_eq!(
        store.admit(COMMAND, FINGERPRINT, OWNER),
        Err(AdmitError::Unknown),
        "lost ACK must not create a second reservation or redispatch"
    );
    assert_eq!(row_state(&db, COMMAND).as_deref(), Some("accepted"));
}

#[test]
fn terminal_reply_replays_byte_exact() {
    let (_dir, db, mut store) = new_store();
    let reply = sample_reply();
    assert!(admit_and_persist(&mut store, COMMAND, &reply));
    assert_eq!(row_state(&db, COMMAND).as_deref(), Some("succeeded"));
    match store.admit(COMMAND, FINGERPRINT, OWNER).expect("replay") {
        AdmitOutcome::Replay(existing) => {
            assert_eq!(existing.state, CommandReceiptState::Succeeded);
            assert_eq!(existing.payload_fingerprint, FINGERPRINT);
            assert_eq!(existing.reply, reply);
        }
        other => panic!("expected replay, got {other:?}"),
    }
    assert!(
        !admit_and_persist(&mut store, COMMAND, &reply),
        "replay must not re-execute"
    );
}

#[test]
fn conflicting_payload_still_rejected_after_terminal_reply() {
    let (_dir, _db, mut store) = new_store();
    assert!(admit_and_persist(&mut store, COMMAND, &sample_reply()));
    assert_eq!(
        store.admit(COMMAND, "different-payload", OWNER),
        Err(AdmitError::Mismatch),
        "同 ID 不同 payload 在终态后仍被指纹守卫拒绝"
    );
}

#[test]
fn foreign_owner_cannot_reuse_same_command_id() {
    let (_dir, _db, mut store) = new_store();
    assert!(matches!(
        store.admit(COMMAND, FINGERPRINT, OWNER).expect("first admit"),
        AdmitOutcome::Admitted
    ));
    assert_eq!(
        store.admit(COMMAND, FINGERPRINT, "device-2"),
        Err(AdmitError::Mismatch),
        "他人命令 ID 不可被另一身份占用或探测"
    );
}

#[test]
fn receipts_reconcile_across_reopen_for_same_identity_but_not_other_identities() {
    let (_dir, db, mut store) = new_store();
    let reply = sample_reply();
    assert!(admit_and_persist(&mut store, COMMAND, &reply));

    let mut reloaded = store_on(&db);
    match reloaded.admit(COMMAND, FINGERPRINT, OWNER).expect("same identity reconciles") {
        AdmitOutcome::Replay(existing) => assert_eq!(existing.reply, reply),
        other => panic!("expected replay, got {other:?}"),
    }
    assert_eq!(
        store.admit(COMMAND, FINGERPRINT, "device-2"),
        Err(AdmitError::Mismatch)
    );
}

#[test]
fn capacity_eviction_means_unknown_and_allows_a_new_reservation() {
    let (_dir, db, mut store) = new_store();
    assert!(admit_and_persist(&mut store, COMMAND, &sample_reply()));
    for index in 0..RECEIPT_POLICY.max_entries {
        assert!(matches!(
            store
                .admit(&format!("filler-{index}"), "hash", OWNER)
                .expect("filler admit"),
            AdmitOutcome::Admitted
        ));
    }
    assert_eq!(row_state(&db, COMMAND), None, "超容必须物理淘汰最旧回执");
    assert!(matches!(
        store.admit(COMMAND, FINGERPRINT, OWNER).expect("re-admit after eviction"),
        AdmitOutcome::Admitted
    ));
}

#[test]
fn ttl_and_future_timestamp_are_unknown_not_terminal_failure() {
    let (_dir, db, _store0) = new_store();
    let now = super::unix_millis() as i64;
    for timestamp in [
        now - RECEIPT_POLICY.ttl_secs as i64 * 1000 - 1_000,
        now + 86_400_000,
    ] {
        seed_row(&db, COMMAND, timestamp, "running", None);
        let mut store = store_on(&db);
        assert!(
            matches!(
                store.admit(COMMAND, FINGERPRINT, OWNER).expect("stale row is absent"),
                AdmitOutcome::Admitted
            ),
            "过期/未来时间戳不得保护旧回执"
        );
    }
}

#[test]
fn updates_retain_original_age_instead_of_extending_ttl() {
    let (_dir, db, _store0) = new_store();
    let original_timestamp = super::unix_millis() as i64 - 60_000;
    seed_row(&db, COMMAND, original_timestamp, "running", None);
    let mut store = store_on(&db);
    assert_eq!(
        store.admit(COMMAND, FINGERPRINT, OWNER),
        Err(AdmitError::Unknown),
        "在飞回执不得被重放"
    );
    store
        .mark_terminal_reply(COMMAND, &sample_reply())
        .expect("persist terminal reply");
    let written = store
        .db
        .read_blocking(|conn| {
            conn.query_row(
                "SELECT accepted_at_ms FROM command_receipts WHERE command_id = ?1",
                [COMMAND],
                |row| row.get::<_, i64>(0),
            )
        })
        .expect("read stored age");
    assert!(
        (written - original_timestamp).unsigned_abs() < 30_000,
        "终态落盘不得把原始受理时间刷新为新 TTL 起点"
    );
}

#[test]
fn restart_keeps_nonterminal_receipts_nonterminal_and_terminal_replies_replayable() {
    let (_dir, db, _store0) = new_store();
    let now = super::unix_millis() as i64;
    seed_row(&db, "accepted", now, "accepted", None);
    seed_row(&db, "running", now, "running", None);
    let reply = sample_reply();
    let mut store = store_on(&db);
    assert!(admit_and_persist(&mut store, COMMAND, &reply));

    let mut reloaded = store_on(&db);
    match reloaded.admit(COMMAND, FINGERPRINT, OWNER).expect("terminal survives restart") {
        AdmitOutcome::Replay(existing) => assert_eq!(existing.reply, reply),
        other => panic!("expected replay, got {other:?}"),
    }
    for id in ["accepted", "running"] {
        assert_eq!(
            reloaded.admit(id, FINGERPRINT, OWNER),
            Err(AdmitError::Unknown),
            "restart alone cannot infer execution outcome or redispatch"
        );
    }
}

#[test]
fn admission_without_terminal_reply_survives_restart_as_unknown() {
    let (_dir, db, _store0) = new_store();
    let mut store = store_on(&db);
    assert!(matches!(
        store.admit(COMMAND, FINGERPRINT, OWNER).expect("first admit"),
        AdmitOutcome::Admitted
    ));
    drop(store);
    let mut reloaded = store_on(&db);
    assert_eq!(reloaded.admit(COMMAND, FINGERPRINT, OWNER), Err(AdmitError::Unknown));
}

#[test]
fn corrupt_row_vocabulary_is_mismatch_not_replayed() {
    let (_dir, db, _store0) = new_store();
    seed_row(&db, "cmd-corrupt", super::unix_millis() as i64, "quantum", None);
    let mut store = store_on(&db);
    assert_eq!(
        store.admit("cmd-corrupt", FINGERPRINT, OWNER),
        Err(AdmitError::Mismatch),
        "unparseable stored state must fail closed, never replay or overwrite"
    );
}

#[test]
fn admission_is_durable_immediately_after_commit() {
    let (_dir, db, mut store) = new_store();
    assert!(matches!(
        store.admit(COMMAND, FINGERPRINT, OWNER).expect("first admit"),
        AdmitOutcome::Admitted
    ));
    let mut witness = store_on(&db);
    assert_eq!(
        witness.admit(COMMAND, FINGERPRINT, OWNER),
        Err(AdmitError::Unknown),
        "占位行提交后必须立即可见"
    );
}

#[test]
fn terminal_state_without_reply_is_not_fabricated() {
    let (_dir, db, _store0) = new_store();
    seed_row(&db, COMMAND, super::unix_millis() as i64, "succeeded", None);
    let mut store = store_on(&db);
    assert_eq!(
        store.admit(COMMAND, FINGERPRINT, OWNER),
        Err(AdmitError::Unknown),
        "引擎类 succeeded 不得伪装出 V3 同步回执"
    );
}

#[test]
fn terminal_reply_survives_restart() {
    let (_dir, db, _store0) = new_store();
    let mut store = store_on(&db);
    let reply = sample_reply();
    assert!(admit_and_persist(&mut store, COMMAND, &reply));
    drop(store);
    let mut reloaded = store_on(&db);
    match reloaded.admit(COMMAND, FINGERPRINT, OWNER).expect("replay after restart") {
        AdmitOutcome::Replay(existing) => assert_eq!(existing.reply, reply),
        other => panic!("expected replay, got {other:?}"),
    }
}
