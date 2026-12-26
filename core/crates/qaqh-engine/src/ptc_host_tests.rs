#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;
use std::sync::Arc;

use qaqh_protocol::{PermissionGrantScope, TurnId};
use qaqh_session::db as db_store;
use qaqh_session::owner::OwnerDirectory;
use qaqh_tool_core::PTC_TOOL_NAME;
use qaqh_tools::workspace::registration::build_session_tool_surface;
use qaqh_tools::workspace::todo::MemoryTodoHost;
use qaqh_tools::workspace::tool_core_v2::ErasedAsyncTool;
use tokio::sync::watch;

use crate::ports::PermissionAnswer;
use crate::provider_job::ProviderRequestSpec;
use crate::service::QaqhService;
use crate::session_loop::SessionLoop;
use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};
use crate::tool_surface::apply_mode_allowlists_for_mode;

#[test]
fn ptc_mode_exposes_run_code_hides_wrapped_tools_and_renders_sdk() {
    let surface = build_session_tool_surface(
        Arc::new(MemoryTodoHost::default()),
        vec![ErasedAsyncTool::erase(qaqh_tools::ptc::RunCodeTool)],
    );
    let mut manager = surface
        .manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    apply_mode_allowlists_for_mode(&mut manager, "ptc", Vec::new(), None);
    let ptc_defs = manager.filtered_defs();
    let ptc_names: Vec<&str> = ptc_defs.iter().map(|d| d.function.name.as_str()).collect();
    assert!(ptc_names.contains(&PTC_TOOL_NAME));
    assert!(manager.is_callable(PTC_TOOL_NAME));
    for wrapped in surface.registry.ptc_wrapped_names() {
        let wrapped = wrapped.as_str();
        assert!(
            !ptc_names.contains(&wrapped),
            "wrapped tool {wrapped} must stay hidden"
        );
        assert!(
            !manager.is_callable(wrapped),
            "wrapped tool {wrapped} must not be directly callable"
        );
    }
    assert!(manager.is_callable("tool_search"));
    assert!(manager.is_callable("todo_write"));
    let sdk = crate::ptc_host::ptc_instructions("ptc", &manager).expect("sdk instructions");
    assert!(sdk.contains("declare const tools:"));
    assert!(
        !sdk.contains("description?:"),
        "description belongs on outer JSON schema, not internal JS SDK"
    );

    apply_mode_allowlists_for_mode(&mut manager, "standard", Vec::new(), None);
    let std_defs = manager.filtered_defs();
    let std_names: Vec<&str> = std_defs.iter().map(|d| d.function.name.as_str()).collect();
    assert!(!std_names.contains(&PTC_TOOL_NAME));
    assert!(!manager.is_callable(PTC_TOOL_NAME));
    assert!(std_names.contains(&"read"));
    assert!(manager.is_callable("read"));
    assert!(crate::ptc_host::ptc_instructions("standard", &manager).is_none());
}

#[tokio::test]
async fn set_tool_mode_allows_pre_turn_switch_and_locks_once_session_starts() {
    let dir = tempfile::tempdir().unwrap();
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("QAQH_DATA_DIR", dir.path().join(".qaqh"));
        std::env::set_var("HOME", dir.path());
    }
    let service = QaqhService::init(qaqh_config_schema::platform::data_dir());
    let rev = service.provider_catalog().unwrap()["revision"]
        .as_u64()
        .unwrap();
    service
        .provider_upsert(
            "ptc-test-provider",
            &crate::service::providers::ProviderUpsertDto {
                name: "PTC Test".into(),
                base_url: "http://127.0.0.1:9".into(),
                wire: qaqh_config_schema::provider::Wire::Responses,
                credential: qaqh_config_schema::provider::CredentialSource::ApiKey,
                api_key: crate::service::providers::SecretWrite::Set("sk-ptc-test".into()),
                headers: Default::default(),
                compat: None,
            },
            Some(rev),
        )
        .await
        .unwrap();
    let rev = service.provider_catalog().unwrap()["revision"]
        .as_u64()
        .unwrap();
    service
        .provider_model_upsert(
            "ptc-test-provider",
            "ptc-test-model",
            Some(rev),
            qaqh_config_schema::profile::ModelDef::default(),
        )
        .await
        .unwrap();
    let rev = service.provider_catalog().unwrap()["revision"]
        .as_u64()
        .unwrap();
    service
        .set_default_model_selection(
            Some(rev),
            qaqh_config_schema::profile::ModelSelection {
                provider_id: "ptc-test-provider".into(),
                model_id: "ptc-test-model".into(),
                options: Default::default(),
            },
        )
        .await
        .unwrap();
    let workdir = tempfile::tempdir().unwrap();
    let session_id = service
        .create_session_command(
            Some(workdir.path().to_string_lossy().into_owned()),
            Some("lock-test".into()),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    let sid = session_id.as_str().to_string();

    service.set_tool_mode(&sid, "ptc").await.unwrap();
    assert_eq!(service.session_meta(&sid).unwrap().tool_mode, "ptc");

    service.set_tool_mode(&sid, "standard").await.unwrap();
    assert_eq!(service.session_meta(&sid).unwrap().tool_mode, "standard");

    let owner = service.owners.get_or_create(&sid);
    owner
        .start_turn("T-LOCK-1", Some("IN-LOCK-1".into()))
        .await
        .unwrap();

    let err = service
        .set_tool_mode(&sid, "ptc")
        .await
        .expect_err("mid-session tool_mode switch must fail closed");
    assert!(err.contains("frozen"), "unexpected error: {err}");
    assert_eq!(service.session_meta(&sid).unwrap().tool_mode, "standard");
}

#[tokio::test]
async fn ptc_run_code_persists_brief_and_executes_wrapped_subcall_with_approval() {
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("hello.txt");
    std::fs::write(&sample, "ptc-ok\n").unwrap();

    let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).unwrap());
    let session_id = "S-PTC-EXEC";
    let owner = owners
        .create_session(db_store::sessions::NewSession {
            session_id: session_id.into(),
            parent_session_id: None,
            title: "ptc".into(),
            title_source: Some("user".into()),
            cwd: None,
            model: None,
            tool_mode: Some("ptc".into()),
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        })
        .await
        .unwrap();

    let surface = build_session_tool_surface(
        Arc::new(MemoryTodoHost::default()),
        vec![ErasedAsyncTool::erase(qaqh_tools::ptc::RunCodeTool)],
    );
    {
        let mut manager = surface.manager.lock().unwrap();
        apply_mode_allowlists_for_mode(&mut manager, "ptc", Vec::new(), None);
    }
    let mut policy = ToolPolicySnapshot::workspace_write(dir.path());
    policy.permission_level = qaqh_tools::workspace::PermissionLevel::ReadOnly;
    let port = Arc::new(WorkspaceToolPort::new(
        session_id,
        Arc::clone(&surface.manager),
        policy,
        owner.lifecycle(),
        Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
    ));
    port.install_native_registry(surface.registry);

    let provider = qaqh_llm::ProviderConfig::chat(
        "http://127.0.0.1:0",
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    let spec = ProviderRequestSpec::new(provider, 1024);
    let loop_ = SessionLoop::new(
        session_id,
        Arc::clone(&owner),
        port,
        spec,
        dir.path().to_path_buf(),
    );

    let turn = TurnId::new("T-PTC-1").unwrap();
    owner
        .start_turn(turn.as_str(), Some("IN-PTC-1".into()))
        .await
        .unwrap();

    let args_val = serde_json::json!({
        "description": "读取并写入校验文件",
        "code": format!(
            "const r = await tools.read({{ path: {} }}); await tools.write({{ file_path: {}, content: 'written' }}); return r;",
            serde_json::to_string(&sample.to_string_lossy().to_string()).unwrap(),
            serde_json::to_string(&dir.path().join("out.txt").to_string_lossy().to_string()).unwrap(),
        ),
    });
    let empty_rewrites = HashMap::new();
    let empty_str = HashMap::new();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let loop_for_answer = Arc::clone(&loop_);
    let answer_task = tokio::spawn(async move {
        for _ in 0..200 {
            if loop_for_answer.respond_permission(
                "C-PTC-1:ptc:2",
                PermissionAnswer {
                    approved: true,
                    trust_folder: false,
                    scope: PermissionGrantScope::Once,
                },
            ) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    });

    let cwd_str = dir.path().to_string_lossy().to_string();
    let (messages, _directive) = loop_
        .execute_tool_batch(
            &turn,
            None,
            &[("C-PTC-1".to_string(), PTC_TOOL_NAME.to_string(), args_val)],
            &cancel_rx,
            &cwd_str,
            &empty_rewrites,
            &empty_str,
            &empty_str,
        )
        .await
        .expect("batch completed");
    assert!(
        answer_task.await.unwrap(),
        "expected PTC write subcall approval prompt"
    );
    let rendered = format!("{messages:?}");
    assert!(
        rendered.contains("ptc-ok"),
        "missing read output in {rendered}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "written"
    );

    let snap = owner.snapshot().await.unwrap();
    let row = snap
        .tool_calls
        .iter()
        .find(|t| t.tool_call_id.as_str() == "C-PTC-1")
        .unwrap();
    assert_eq!(row.description.as_deref(), Some("读取并写入校验文件"));
}

#[tokio::test]
async fn ptc_preserves_structured_subcall_errors_and_sdk_field_docs() {
    let dir = tempfile::tempdir().unwrap();
    let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).unwrap());
    let session_id = "S-PTC-ERR";
    let owner = owners
        .create_session(db_store::sessions::NewSession {
            session_id: session_id.into(),
            parent_session_id: None,
            title: "ptc-err".into(),
            title_source: Some("user".into()),
            cwd: None,
            model: None,
            tool_mode: Some("ptc".into()),
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        })
        .await
        .unwrap();

    let surface = build_session_tool_surface(
        Arc::new(MemoryTodoHost::default()),
        vec![ErasedAsyncTool::erase(qaqh_tools::ptc::RunCodeTool)],
    );
    {
        let mut manager = surface.manager.lock().unwrap();
        apply_mode_allowlists_for_mode(&mut manager, "ptc", Vec::new(), None);
        let sdk = crate::ptc_host::ptc_instructions("ptc", &manager).expect("sdk instructions");
        assert!(
            sdk.contains("Wait ms (5000..=300000 poll; 250..=30000 send).")
                && sdk.contains("Hard timeout in ms."),
            "SDK must preserve write_stdin yield_time_ms and exec_command timeout_ms docs:\n{sdk}"
        );
        assert!(
            sdk.contains("Aggregate aggressively") && sdk.contains("did you forget to return?"),
            "SDK must guide batching and visible output:\n{sdk}"
        );
        assert!(
            sdk.contains("NOT inherited after a session fork") && sdk.contains("every key unverified"),
            "SDK must explain state lifecycle:\n{sdk}"
        );
    }
    let mut policy = ToolPolicySnapshot::workspace_write(dir.path());
    policy.permission_level = qaqh_tools::workspace::PermissionLevel::SkipPermissions;
    let port = Arc::new(WorkspaceToolPort::new(
        session_id,
        Arc::clone(&surface.manager),
        policy,
        owner.lifecycle(),
        Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
    ));
    port.install_native_registry(surface.registry);

    let provider = qaqh_llm::ProviderConfig::chat(
        "http://127.0.0.1:0",
        "sk-test",
        "test-model",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );
    let spec = ProviderRequestSpec::new(provider, 1024);
    let loop_ = SessionLoop::new(
        session_id,
        Arc::clone(&owner),
        port,
        spec,
        dir.path().to_path_buf(),
    );

    let turn = TurnId::new("T-PTC-ERR-1").unwrap();
    owner
        .start_turn(turn.as_str(), Some("IN-PTC-ERR-1".into()))
        .await
        .unwrap();

    let empty_rewrites = HashMap::new();
    let empty_str = HashMap::new();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let cwd_str = dir.path().to_string_lossy().to_string();

    let read_args = serde_json::json!({
        "description": "读取不存在文件",
        "code": "await tools.read({ path: 'missing_spec.md' });",
    });
    let (messages, _) = loop_
        .execute_tool_batch(
            &turn,
            None,
            &[(
                "C-PTC-ERR-1".to_string(),
                PTC_TOOL_NAME.to_string(),
                read_args,
            )],
            &cancel_rx,
            &cwd_str,
            &empty_rewrites,
            &empty_str,
            &empty_str,
        )
        .await
        .expect("batch completed");
    let rendered = format!("{messages:?}");
    assert!(
        rendered.contains("resource_missing"),
        "must preserve resource_missing code: {rendered}"
    );
    assert!(
        rendered.contains("missing_spec.md"),
        "must preserve missing path detail: {rendered}"
    );

    let exec_args = serde_json::json!({
        "description": "测试无效空命令",
        "code": "await tools.exec_command({ cmd: '   ' });",
    });
    let (messages, _) = loop_
        .execute_tool_batch(
            &turn,
            None,
            &[(
                "C-PTC-ERR-2".to_string(),
                PTC_TOOL_NAME.to_string(),
                exec_args,
            )],
            &cancel_rx,
            &cwd_str,
            &empty_rewrites,
            &empty_str,
            &empty_str,
        )
        .await
        .expect("batch completed");
    let rendered = format!("{messages:?}");
    assert!(
        rendered.contains("ArgsDecode"),
        "must preserve ArgsDecode stage: {rendered}"
    );
    assert!(
        rendered.contains("field_violation"),
        "must preserve field_violation code: {rendered}"
    );
    assert!(
        rendered.contains("cmd must not be empty"),
        "must preserve exact validation error detail: {rendered}"
    );
}

#[test]
fn ptc_report_compacts_all_ok_subcalls_expands_failures_and_clamps_to_16k() {
    use qaqh_tools::ptc::{RunOutcome, RunReport, SubCallRecord};
    use std::time::Duration;

    let ok_report = RunReport {
        outcome: RunOutcome::Completed {
            value: None,
            state_reset: false,
        },
        subcalls: (1..=6)
            .map(|i| SubCallRecord {
                call_id: format!("call_x:ptc:{i}"),
                tool: "edit".to_string(),
                ok: true,
                failure_code: None,
                failure_summary: None,
            })
            .collect(),
        console: vec!["[log] done".to_string()],
        console_truncated: false,
        state_dirty_keys: Vec::new(),
        state_summary: None,
        elapsed: Duration::from_millis(260),
    };
    let (ok, text) = crate::ptc_host::format_report(&ok_report);
    assert!(ok);
    assert!(!text.contains("(completed with undefined)"), "{text}");
    assert!(!text.contains("--- console ---"), "{text}");
    assert!(!text.contains("call_x:ptc:1"), "{text}");
    assert_eq!(text, "[log] done\n[subcalls: 6 ok · 260ms]");

    let mixed_report = RunReport {
        outcome: RunOutcome::Completed {
            value: None,
            state_reset: false,
        },
        subcalls: vec![
            SubCallRecord {
                call_id: "call_y:ptc:1".to_string(),
                tool: "read".to_string(),
                ok: true,
                failure_code: None,
                failure_summary: None,
            },
            SubCallRecord {
                call_id: "call_y:ptc:2".to_string(),
                tool: "read".to_string(),
                ok: false,
                failure_code: Some("resource_missing".to_string()),
                failure_summary: Some("no such file".to_string()),
            },
        ],
        console: vec![],
        console_truncated: false,
        state_dirty_keys: Vec::new(),
        state_summary: None,
        elapsed: Duration::from_millis(40),
    };
    let (ok, text) = crate::ptc_host::format_report(&mixed_report);
    assert!(ok);
    assert!(text.contains("[subcalls: 1 ok, 1 failed · 40ms]"), "{text}");
    assert!(
        text.contains("call_y:ptc:2 · read · failed(resource_missing: no such file)"),
        "{text}"
    );
    assert!(!text.contains("call_y:ptc:1"), "{text}");

    let huge_report = RunReport {
        outcome: RunOutcome::Completed {
            value: None,
            state_reset: false,
        },
        subcalls: vec![],
        console: vec!["a".repeat(25_000)],
        console_truncated: false,
        state_dirty_keys: Vec::new(),
        state_summary: None,
        elapsed: Duration::from_millis(10),
    };
    let (_, huge_text) = crate::ptc_host::format_report(&huge_report);
    assert!(huge_text.contains("[report_truncated:"), "{huge_text}");
    assert!(
        huge_text.chars().count() < 16_200,
        "{}",
        huge_text.chars().count()
    );

    let js_failure_report = RunReport {
        outcome: RunOutcome::Failed {
            kind: qaqh_tools::ptc::RunFailureKind::JsException,
            message: "Error: boom".to_string(),
            tool_error: None,
            state_reset: false,
        },
        subcalls: vec![],
        console: vec![],
        console_truncated: false,
        state_dirty_keys: vec!["a".to_string(), "b".to_string()],
        state_summary: Some("a(number), b(number)".to_string()),
        elapsed: Duration::from_millis(5),
    };
    let (ok, text) = crate::ptc_host::format_report(&js_failure_report);
    assert!(!ok);
    assert!(
        text.contains("state was NOT reset") && text.contains("ANY key may be partially modified"),
        "missing honest warning: {text}"
    );
    assert!(
        text.contains("a, b") && text.contains("clue only"),
        "missing dirty-key clue: {text}"
    );
    assert!(
        text.contains("reset=true"),
        "missing escape hatch: {text}"
    );
    assert!(
        text.contains("state: a(number), b(number)"),
        "missing state listing: {text}"
    );

    let no_output = RunReport {
        outcome: RunOutcome::Completed {
            value: None,
            state_reset: false,
        },
        subcalls: vec![SubCallRecord {
            call_id: "c:ptc:1".to_string(),
            tool: "read".to_string(),
            ok: true,
            failure_code: None,
            failure_summary: None,
        }],
        console: vec![],
        console_truncated: false,
        state_dirty_keys: Vec::new(),
        state_summary: None,
        elapsed: Duration::from_millis(1),
    };
    let (ok, text) = crate::ptc_host::format_report(&no_output);
    assert!(ok);
    assert!(
        text.contains("did you forget to return?"),
        "missing no-output hint: {text}"
    );
}
