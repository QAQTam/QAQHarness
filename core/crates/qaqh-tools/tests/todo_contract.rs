
use serde_json::json;

#[test]
fn public_schema_exposes_todo_write_update_with_no_legacy_names() {
    let manager = qaqh_tools::workspace::registration::build_tool_manager(std::sync::Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let guard = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let definitions = guard.all_defs();
    let names: Vec<&str> = definitions
        .iter()
        .map(|definition| definition.function.name.as_str())
        .collect();

    assert!(names.contains(&"todo_write"), "missing todo_write");
    assert!(names.contains(&"todo_update"), "missing todo_update");
    let todo_prefixed: Vec<_> = names
        .iter()
        .filter(|name| name.starts_with("todo_"))
        .copied()
        .collect();
    assert_eq!(
        todo_prefixed.len(),
        2,
        "exactly the two text-format todo tools must be exposed, got {todo_prefixed:?}"
    );

    assert!(!names.contains(&"todo"));
    assert!(!names.contains(&"task"));
    assert!(
        !names.contains(&"todo_list"),
        "todo_list must not be exposed to the model (retired from the tool face)"
    );
    for definition in &definitions {
        if !definition.function.name.starts_with("todo_") {
            continue;
        }
        assert!(
            !definition.function.description.contains("Goal"),
            "the frozen Goal workflow must not be advertised to the model"
        );
    }

    let find = |name: &str| {
        definitions
            .iter()
            .find(|definition| definition.function.name == name)
            .expect("todo definition")
    };
    let write = find("todo_write");
    assert_eq!(write.function.parameters["required"], json!(["list"]));
    assert_eq!(
        write.function.parameters["additionalProperties"],
        json!(false)
    );
    assert_eq!(
        write.function.parameters["properties"]["list"]["type"],
        json!("string"),
        "todo_write takes one plain-text block (apply_patch-style), not an items array"
    );

    assert!(
        write.function.description.contains("full-replace"),
        "todo_write description must advertise full-replace semantics"
    );
    assert!(
        write.function.description.contains("01-99"),
        "todo_write description must document 01-99 IDs"
    );

    let update = find("todo_update");
    assert_eq!(
        update.function.parameters["required"],
        json!(["id", "status"])
    );
    assert_eq!(
        update.function.parameters["properties"]["id"]["type"],
        json!("integer")
    );
    assert_eq!(
        update.function.parameters["properties"]["status"]["enum"],
        json!(["pending", "in_progress", "completed", "cancelled"])
    );
    assert_eq!(
        update.function.parameters["additionalProperties"],
        json!(false)
    );
    assert!(
        update.function.parameters["properties"]["title"].is_null(),
        "id-based updates: todo_update must not take a title"
    );
}

#[tokio::test]
async fn manual_status_transitions_round_trip_to_the_frontend_contract() {

    let todo_host: std::sync::Arc<dyn qaqh_tools::workspace::todo::TodoHost> =
        std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default());
    qaqh_tools::workspace::runtime::init_tools(vec![], std::sync::Arc::clone(&todo_host));

    let ctx = qaqh_tools::workspace::runtime::ToolCtx {
        session_id: "todo-contract".into(),
        permission_level: 1,
        workspace_root: None,
        sandbox: None,
    };

    let create = qaqh_tools::workspace::execution::execute_with_context(
        "todo_write",
        serde_json::json!({"list": "- [ ] Working | item 0\n- [ ] Done | item 1\n- [ ] Cancelled | item 2\n- [ ] Waiting | item 3"})
            .to_string()
            .as_str(),
        "todo-create",
        None,
        &ctx,
    )
    .await;
    assert!(create.success, "create failed: {}", create.content);

    let working = qaqh_tools::workspace::execution::execute_with_context(
        "todo_update",
        r#"{"id":1,"status":"in_progress"}"#,
        "todo-working",
        None,
        &ctx,
    )
    .await;
    assert!(
        working.success,
        "working update failed: {}",
        working.content
    );

    let completed = qaqh_tools::workspace::execution::execute_with_context(
        "todo_update",
        r#"{"id":2,"status":"completed","evidence":"verified"}"#,
        "todo-completed",
        None,
        &ctx,
    )
    .await;
    assert!(
        completed.success,
        "completed update failed: {}",
        completed.content
    );

    let cancelled = qaqh_tools::workspace::execution::execute_with_context(
        "todo_update",
        r#"{"id":3,"status":"cancelled"}"#,
        "todo-cancelled",
        None,
        &ctx,
    )
    .await;
    assert!(
        cancelled.success,
        "cancel operation failed: {}",
        cancelled.content
    );

    let status: serde_json::Value = serde_json::from_str(
        &qaqh_tools::workspace::todo::todo_status_json(&*todo_host, "todo-contract").expect("status JSON"),
    )
    .expect("parse status JSON");
    assert_eq!(status["mode"], "manual");

    assert_eq!(status["current_id"], "01");
    assert_eq!(status["current_title"], "Working");
    assert_eq!(status["pending"], 1);
    assert_eq!(status["in_progress"], 1);
    assert_eq!(status["completed"], 1);
    assert_eq!(status["cancelled"], 1);
    assert_eq!(status["total"], 4);
    let items = status["items"].as_array().expect("items");
    assert_eq!(items[1]["status"], "completed");
    assert_eq!(items[1]["evidence"], "verified");
    assert_eq!(items[2]["status"], "cancelled");

    let store = qaqh_tools::workspace::todo::load_todo_for(&*todo_host, "todo-contract").expect("load todo");
    assert_eq!(store.mode, qaqh_tools::workspace::todo::TodoMode::Manual);
}

#[test]
fn web_fetch_output_enters_authorization_resources() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let out = workspace.join("notes").join("page.md");

    let paths = qaqh_tools::workspace::permission::extract_target_paths_in(
        "web_fetch",
        &serde_json::json!({"url": "https://example.com", "output": "notes/page.md"}),
        &workspace,
    );

    let read_only = qaqh_tools::workspace::permission::extract_target_paths_in(
        "web_fetch",
        &serde_json::json!({"url": "https://example.com"}),
        &workspace,
    );

    assert!(
        read_only.is_empty(),
        "web_fetch without `output` must declare no path: {read_only:?}"
    );
    assert!(
        paths.contains(&out),
        "web_fetch output missing from authorization resources: {paths:?}"
    );
}
