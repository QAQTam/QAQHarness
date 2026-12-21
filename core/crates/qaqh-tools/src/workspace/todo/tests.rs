
use super::actions::todo_set_for;
use super::model::{TodoStatus, TodoStore};
use super::store::{load_todo_for, todo_meta_snapshot};
use serde_json::Value;

static SESSION_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn with_isolated_todo<F: FnOnce(&std::sync::Arc<super::host::MemoryTodoHost>, &str)>(f: F) {
    let n = SESSION_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let host = std::sync::Arc::new(super::host::MemoryTodoHost::default());
    let session_id = format!("test-seed-{n}");
    f(&host, &session_id);
}

fn parse(result: &Result<String, String>) -> serde_json::Value {
    serde_json::from_str(result.as_ref().unwrap()).unwrap()
}

fn titles(store: &TodoStore) -> Vec<String> {
    store.items.iter().map(|item| item.title.clone()).collect()
}

fn typed_write(
    host: &super::host::MemoryTodoHost,
    session_id: &str,
    args: Value,
) -> Result<serde_json::Value, serde_json::Value> {
    super::typed::todo_write_for_typed(host, session_id, &args)
        .and_then(|out| serde_json::to_value(&out).map_err(|error| format!("todo.write: {error}")))
        .map_err(|error| parse_error_envelope(&error))
}

fn typed_update(
    host: &super::host::MemoryTodoHost,
    session_id: &str,
    args: Value,
) -> Result<serde_json::Value, serde_json::Value> {
    todo_set_for(host, session_id, &args)
        .map(|text| parse_tool_result(&text))
        .map_err(|error| parse_error_envelope(&error))
}

fn write_list(host: &super::host::MemoryTodoHost, session_id: &str, text: &str) -> serde_json::Value {
    typed_write(host, session_id, serde_json::json!({ "list": text }))
        .unwrap_or_else(|error| panic!("todo_write 不得失败: {error}"))
}

fn update_id(
    host: &super::host::MemoryTodoHost,
    session_id: &str,
    id: u8,
    status: &str,
) -> serde_json::Value {
    typed_update(host, session_id, serde_json::json!({ "id": id, "status": status }))
        .unwrap_or_else(|error| panic!("todo_update {id}→{status} 不得失败: {error}"))
}

fn parse_tool_result(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

fn parse_error_envelope(raw: &str) -> serde_json::Value {
    serde_json::from_str(raw)
        .unwrap_or_else(|_| serde_json::json!({ "code": "tool_error", "message": raw }))
}

#[test]
fn write_parses_the_full_text_block() {
    with_isolated_todo(|host, session_id| {
        let out = write_list(host, session_id, "- [ ] alpha | 描述 A\n- [~] beta\n- [x] gamma | | verified");
        assert_eq!(out["total"], 3);
        assert_eq!(out["in_progress"], 1);
        let items = out["items"].as_array().unwrap();
        assert_eq!(items[0]["title"], "alpha");
        assert_eq!(items[0]["description"], "描述 A");
        assert_eq!(items[0]["status"], "pending");
        assert_eq!(items[1]["status"], "in_progress");
        assert_eq!(items[2]["status"], "completed");
        assert_eq!(items[2]["evidence"], "verified");

        assert_eq!(items[0]["id"], "01");
        assert_eq!(items[1]["id"], "02");
        assert_eq!(items[2]["id"], "03");
    });
}

#[test]
fn write_allows_duplicate_titles_with_distinct_ids() {
    with_isolated_todo(|host, session_id| {
        let out = write_list(host, session_id, "- [ ] same\n- [x] same");
        let items = out["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "01");
        assert_eq!(items[1]["id"], "02");
    });
}

#[test]
fn write_empty_clears_the_list() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] a");
        let cleared = write_list(host, session_id, "");
        assert_eq!(cleared["total"], 0);
        assert!(load_todo_for(&**host, session_id).unwrap().items.is_empty());
        assert_eq!(todo_meta_snapshot(&**host, session_id), None, "空列表不注入");
    });
}

#[test]
fn write_rebuild_replaces_instead_of_appending() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] a\n- [~] b");
        let out = write_list(host, session_id, "- [x] a\n- [~] c");
        assert_eq!(out["total"], 2);
        let store = load_todo_for(&**host, session_id).unwrap();
        assert_eq!(titles(&store), ["a", "c"], "未引用的 b 随覆写消失");
        assert_eq!(store.items[0].status, TodoStatus::Completed);
        assert_eq!(store.items[0].id, "01", "全量覆写必须重置 ID 为 01..N");
        assert_eq!(store.items[1].id, "02");
    });
}

#[test]
fn parallel_in_progress_is_allowed() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [~] a\n- [~] b\n- [ ] c");
        let store = load_todo_for(&**host, session_id).unwrap();
        assert_eq!(
            store
                .items
                .iter()
                .filter(|item| item.status == TodoStatus::InProgress)
                .count(),
            2,
            "允许多个 todo 同时处于正在工作阶段"
        );

        assert_eq!(store.current_id.as_deref(), Some("01"));
    });
}

#[test]
fn update_output_carries_full_items() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [~] a\n- [ ] b");
        let after = update_id(host, session_id, 1, "completed");
        assert_eq!(after["item"]["id"], "01");
        assert_eq!(after["item"]["status"], "completed");
        let items = after["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "completed");
        assert_eq!(items[1]["status"], "pending");
    });
}

#[test]
fn update_unknown_id_lists_the_current_list() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] real-task");
        let error = typed_update(host, session_id, serde_json::json!({
            "id": 9, "status": "completed"
        }))
        .expect_err("不存在的 id 必须 not_found");
        assert_eq!(error["code"], "not_found");

        let message = error["message"].as_str().unwrap_or_default();
        let hint = error["hint"].as_str().unwrap_or_default();
        assert!(message.contains("09"), "错误消息必须包含目标 id: {error:?}");
        assert!(
            hint.contains("01") && hint.contains("real-task"),
            "错误提示必须列出带 id 的当前清单: {error:?}"
        );
    });
}

#[test]
fn meta_snapshot_none_without_a_list() {
    with_isolated_todo(|host, session_id| {
        assert_eq!(todo_meta_snapshot(&**host, session_id), None, "无列表不注入");
        write_list(host, session_id, "");

        assert_eq!(todo_meta_snapshot(&**host, session_id), None);
    });
}

#[test]
fn meta_snapshot_compact_line_names_the_active_task() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [x] first\n- [~] second\n- [ ] third");
        let snapshot = todo_meta_snapshot(&**host, session_id).expect("活跃列表必须注入");
        assert!(snapshot.contains("1/3 done"), "{snapshot}");
        assert!(snapshot.contains("now: second"), "{snapshot}");
        assert!(snapshot.contains("in_progress"), "{snapshot}");

        assert_eq!(snapshot.lines().count(), 1);
    });
}

#[test]
fn meta_snapshot_all_done_notifies_once() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [~] a\n- [ ] b");
        update_id(host, session_id, 1, "completed");
        update_id(host, session_id, 2, "cancelled");

        let cleared = todo_meta_snapshot(&**host, session_id).expect("全 done 必须回一次 cleared");
        assert!(cleared.contains("all tasks done"), "{cleared}");
        assert!(load_todo_for(&**host, session_id).unwrap().archived, "归档位必须置位");

        assert_eq!(todo_meta_snapshot(&**host, session_id), None);
        assert_eq!(todo_meta_snapshot(&**host, session_id), None);
    });
}

#[test]
fn meta_snapshot_unarchives_on_rebuild() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [x] a | | done");

        let cleared = todo_meta_snapshot(&**host, session_id).expect("首次快照回 cleared");
        assert!(cleared.contains("all tasks done"), "{cleared}");
        assert_eq!(todo_meta_snapshot(&**host, session_id), None);

        write_list(host, session_id, "- [~] fresh");
        assert!(!load_todo_for(&**host, session_id).unwrap().archived);
        let snapshot = todo_meta_snapshot(&**host, session_id).expect("重建后恢复注入");
        assert!(snapshot.contains("now: fresh"), "{snapshot}");
    });
}

#[test]
fn typed_entries_reject_cross_fields() {
    with_isolated_todo(|host, session_id| {

        assert!(typed_write(host, session_id, serde_json::json!({"list": "- [ ] t", "items": []})).is_err());
        assert!(
            typed_write(host, session_id, serde_json::json!({"items": [{"title": "t", "status": "pending"}]}))
                .is_err()
        );
        assert!(typed_write(host, session_id, serde_json::json!({"title": "t"})).is_err());

        assert!(typed_update(host, session_id, serde_json::json!({"ids": [1], "status": "pending"})).is_err());
        assert!(typed_update(host, session_id, serde_json::json!({"title": "x", "status": "pending"})).is_err());
        assert!(typed_update(host, session_id, serde_json::json!({"id": "01", "status": "pending"})).is_err());
        assert!(typed_update(host, session_id, serde_json::json!({"id": 0, "status": "pending"})).is_err());
        assert!(typed_update(host, session_id, serde_json::json!({"id": 100, "status": "pending"})).is_err());
        assert!(
            typed_update(host, session_id, serde_json::json!({"updates": [{"id": 1, "status": "pending"}]}))
                .is_err()
        );
    });
}

#[test]
fn v1_v2_action_vocabulary_retired() {
    with_isolated_todo(|host, session_id| {
        for verb in [
            "create",
            "insert",
            "set",
            "list",
            "create_batch",
            "update",
            "cancel",
        ] {
            assert!(
                typed_write(host, session_id, serde_json::json!({ "action": verb, "list": "" })).is_err(),
                "action={verb} 必须返回错误"
            );
        }
    });
}

#[test]
fn session_parameterized_set_and_list_hit_explicit_session() {

    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] 工具路径建项");
        let set = parse(&todo_set_for(
            &**host,
            session_id,
            &serde_json::json!({"id": 1, "status": "completed", "evidence": "via CLI"}),
        ));
        assert_eq!(set["item"]["status"], "completed");
        let listed = parse(&super::actions::todo_list_for(
            &**host,
            session_id,
            &serde_json::json!({}),
        ));
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        assert_eq!(listed["items"][0]["status"], "completed");
    });
}

#[test]
fn set_status_never_erases_metadata() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] Keep me | Keep this too");
        typed_update(host, session_id, serde_json::json!({
            "id": 1, "status": "in_progress"
        }))
        .unwrap();
        typed_update(host, session_id, serde_json::json!({
            "id": 1, "status": "completed", "evidence": "verified"
        }))
        .unwrap();
        let store = load_todo_for(&**host, session_id).unwrap();
        assert_eq!(store.items[0].title, "Keep me");
        assert_eq!(store.items[0].description, "Keep this too");
        assert_eq!(store.items[0].evidence.as_deref(), Some("verified"));
        assert_eq!(store.items[0].status, TodoStatus::Completed);
        assert_eq!(store.items[0].id, "01");
    });
}

#[test]
fn update_by_id_keeps_duplicate_titles_isolated() {
    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] dup\n- [ ] dup");
        update_id(host, session_id, 2, "in_progress");
        let store = load_todo_for(&**host, session_id).unwrap();
        assert_eq!(store.items[0].status, TodoStatus::Pending);
        assert_eq!(store.items[1].status, TodoStatus::InProgress);
        assert_eq!(store.current_id.as_deref(), Some("02"));
    });
}

#[test]
fn concurrent_updates_all_take_effect() {

    with_isolated_todo(|host, session_id| {
        write_list(host, session_id, "- [ ] t1\n- [ ] t2\n- [ ] t3\n- [ ] t4");
        let session_id = session_id.to_string();
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let sid = session_id.clone();
                let host = std::sync::Arc::clone(host);
                std::thread::spawn(move || {
                    let id = (worker % 4) + 1;
                    let status = if worker < 4 { "completed" } else { "cancelled" };
                    super::typed::todo_update_for_typed(
                        &*host,
                        &sid,
                        &serde_json::json!({ "id": id, "status": status }),
                    )
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("worker").expect("update ok");
        }
        let store = load_todo_for(&**host, &session_id).unwrap();
        assert_eq!(store.items.len(), 4);
        assert!(
            store.items.iter().all(|item| matches!(
                item.status,
                TodoStatus::Completed | TodoStatus::Cancelled
            )),
            "8 个并发 update 必须全部生效: {:?}",
            store
                .items
                .iter()
                .map(|item| (item.title.clone(), item.status.clone()))
                .collect::<Vec<_>>()
        );
    });
}
