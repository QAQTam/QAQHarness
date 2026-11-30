
use std::path::PathBuf;
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

struct Env {
    _tmp: tempfile::TempDir,
    data: PathBuf,
    workspace: PathBuf,
}

fn setup(label: &str) -> Env {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data = tmp.path().join(format!("{label}-data"));
    let workspace = tmp.path().join(format!("{label}-ws"));
    std::fs::create_dir_all(&data).expect("create data dir");
    std::fs::create_dir_all(&workspace).expect("create workspace");

    unsafe {
        std::env::set_var("QAQH_DATA_DIR", &data);
        std::env::set_var("HOME", tmp.path());
        std::env::set_var("USERPROFILE", tmp.path());
    }
    qaqh_tools::workspace::runtime::init_tools(
        vec![],
        std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default()),
    );
    Env {
        _tmp: tmp,
        data,
        workspace,
    }
}

fn admitted_ctx(env: &Env, session_id: &str) -> qaqh_tools::workspace::runtime::ToolCtx {
    qaqh_tools::workspace::runtime::ToolCtx {
        session_id: session_id.to_string(),
        permission_level: 3,
        workspace_root: Some(env.workspace.to_string_lossy().into_owned()),
        sandbox: None,
    }
}

async fn call(
    name: &str,
    args: serde_json::Value,
    call_id: &str,
    ctx: &qaqh_tools::workspace::runtime::ToolCtx,
) -> qaqh_tools::workspace::execution::ToolExecResult {
    qaqh_tools::workspace::execution::execute_with_context(name, &args.to_string(), call_id, None, ctx)
        .await
}

#[tokio::test]
async fn audit_ledger_traces_calls_end_to_end() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let env = setup("audit-ledger");
    let ctx = admitted_ctx(&env, "audit-ledger");

    let secret = "AUDIT_SECRET_SHOULD_NEVER_APPEAR_42";
    let target = env.workspace.join("secret.txt");
    let write = call(
        "write",
        serde_json::json!({"path": target, "content": secret}),
        "call-1",
        &ctx,
    )
    .await;
    assert!(write.success, "write must succeed: {}", write.content);

    let locked = qaqh_tools::workspace::runtime::ToolCtx {
        session_id: "audit-ledger".to_string(),
        permission_level: 1,
        workspace_root: Some(env.workspace.to_string_lossy().into_owned()),
        sandbox: None,
    };
    let denied = call(
        "write",
        serde_json::json!({"path": env.workspace.join("denied.txt"), "content": "x"}),
        "call-2",
        &locked,
    )
    .await;
    assert!(
        !denied.success,
        "read-only tier write must require approval"
    );

    let missing = call(
        "read",
        serde_json::json!({"path": env.workspace.join("missing.txt")}),
        "call-4",
        &ctx,
    )
    .await;
    assert!(!missing.success, "missing file must fail");

    let ledger = env.data.join("audit").join("v2.jsonl");
    let raw = std::fs::read_to_string(&ledger).expect("read v2 ledger");
    let records: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).expect("parse v2 record"))
        .collect();
    assert_eq!(
        records.len(),
        4,
        "write intent + terminal + rejected + failed read must be audited: {raw}"
    );

    let intent = &records[0];
    assert_eq!(intent["kind"], "tool_intent");
    assert_eq!(intent["seq"], 1);
    assert_eq!(intent["actor"]["session"], "audit-ledger");
    assert_eq!(intent["actor"]["call_id"], "call-1");
    assert_eq!(intent["tool"]["name"], "write");
    assert_eq!(intent["tool"]["category"], "write");
    assert_eq!(intent["decision"]["outcome"], "auto");
    assert!(
        intent.get("result").is_none() || intent["result"].is_null(),
        "intent must not claim a terminal result: {intent}"
    );
    let intent_objects = intent["objects"].as_array().expect("intent objects");
    assert!(
        intent_objects.iter().any(|object| object["path"]
            .as_str()
            .map(|path| path.ends_with("secret.txt"))
            .unwrap_or(false)),
        "intent object path missing: {intent}"
    );
    assert!(
        intent_objects
            .iter()
            .all(|object| object["after_sha"].is_null()),
        "intent must not carry after-fingerprint: {intent}"
    );

    let first = &records[1];
    assert_eq!(first["schema"], "qaqh.audit/v2");
    assert_eq!(first["kind"], "tool_call");
    assert_eq!(first["seq"], 2);
    assert_eq!(first["actor"]["session"], "audit-ledger");
    assert_eq!(first["actor"]["call_id"], "call-1");
    assert_eq!(first["actor"]["sandbox"], false);
    assert_eq!(first["tool"]["name"], "write");
    assert_eq!(first["tool"]["category"], "write");
    assert_eq!(first["tool"]["permission_level"], 3);
    assert_eq!(first["decision"]["outcome"], "auto");
    assert_eq!(first["result"]["status"], "ok");
    assert!(
        first["args"]["hash"].as_str().map(str::len) == Some(64),
        "args hash must be a sha256 hex digest: {first}"
    );
    let objects = first["objects"].as_array().expect("objects array");
    assert!(
        objects.iter().any(|object| object["path"]
            .as_str()
            .map(|path| path.ends_with("secret.txt"))
            .unwrap_or(false)),
        "object path missing: {first}"
    );
    assert!(
        objects.iter().any(|object| object["after_sha"].is_string()),
        "object after-fingerprint missing: {first}"
    );

    let denied_record = &records[2];
    assert_eq!(denied_record["kind"], "tool_rejected");
    assert_eq!(denied_record["actor"]["call_id"], "call-2");
    assert_eq!(denied_record["decision"]["outcome"], "challenge_required");
    assert_eq!(denied_record["result"]["error_code"], "permission_denied");
    assert_eq!(denied_record["tool"]["permission_level"], 1);

    let failed_record = &records[3];
    assert_eq!(failed_record["kind"], "tool_call");
    assert_eq!(failed_record["result"]["status"], "error");
    assert_eq!(failed_record["result"]["error_code"], "resource_missing");

    for (index, record) in records.iter().enumerate() {
        assert_eq!(record["seq"], (index + 1) as u64, "seq must be contiguous");
        assert!(record["ts"].is_string(), "wall clock missing: {record}");
        assert!(
            record["ts_mono_ns"].is_u64(),
            "mono clock missing: {record}"
        );
        assert!(
            record["boot_id"].as_str().map(str::is_empty) == Some(false),
            "boot id missing: {record}"
        );
        if index > 0 {
            assert_eq!(
                record["prev_hash"],
                records[index - 1]["hash"],
                "chain must link record {index}"
            );
        }
    }

    assert!(
        !raw.contains(secret),
        "raw args must never be written to the ledger"
    );

    let report = qaqh_tools::workspace::audit::v2::verify_ledger(&env.data.join("audit"));
    assert!(report.ok, "verify must pass: {report:?}");
    assert_eq!(report.records, 4);
    assert_eq!(report.first_seq, Some(1));
    assert_eq!(report.last_seq, Some(4));

    let csv = std::fs::read_to_string(env.data.join("audit.csv")).expect("read csv");
    let rows: Vec<&str> = csv.lines().collect();
    assert_eq!(
        rows.len(),
        3,
        "csv must mirror terminal/rejected calls: {csv}"
    );
    for row in rows {
        assert_eq!(row.split(',').count(), 15, "row: {row}");
    }
}
