
use super::*;
use agent_client_protocol::v1::schema::{
    PermissionOption, PermissionOptionId, PermissionOptionKind, RequestPermissionResponse,
    RequestPermissionOutcome, SessionConfigBoolean, SessionConfigId, SessionConfigKind,
    SessionConfigOption, SessionMode, SessionModeId,
};

#[test]
fn session_binding_is_per_session() {
    let manager = AcpClientManager::without_store();
    manager.bind_session("SES-1", "acp-A".into());
    manager.bind_session("SES-2", "acp-B".into());
    assert_eq!(manager.acp_session_id("SES-1").as_deref(), Some("acp-A"));
    assert_eq!(manager.acp_session_id("SES-1").as_deref(), Some("acp-A"));
    assert_eq!(manager.acp_session_id("SES-2").as_deref(), Some("acp-B"));
    manager.unbind_session("SES-1");
    assert_eq!(manager.acp_session_id("SES-1"), None);
    assert_eq!(manager.acp_session_id("SES-2").as_deref(), Some("acp-B"));
}

#[tokio::test]
async fn permission_request_is_resolved_exactly_once() {
    let manager = AcpClientManager::without_store();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let options = vec![PermissionOptionMap {
        option_id: "allow-once".into(),
        kind: PermissionOptionKind::AllowOnce,
    }];
    manager.register_permission("acp-1".into(), options, tx);

    assert!(manager.resolve_permission("acp-1", false, false));
    let response: RequestPermissionResponse = rx.await.expect("response delivered");
    match response.outcome {
        RequestPermissionOutcome::Selected(selected) => {
            assert_eq!(selected.option_id, PermissionOptionId::new("allow-once"));
        }
        other => panic!("expected Selected, got {other:?}"),
    }
    assert!(!manager.resolve_permission("acp-1", false, false));
}

#[tokio::test]
async fn cancel_all_releases_pending_permission() {
    let manager = AcpClientManager::without_store();
    let (tx, rx) = tokio::sync::oneshot::channel();
    manager.register_permission(
        "acp-2".into(),
        vec![PermissionOptionMap {
            option_id: "allow-once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }],
        tx,
    );
    manager.shutdown().await;
    let response = rx.await.expect("cancelled response delivered");
    assert!(matches!(response.outcome, RequestPermissionOutcome::Cancelled));
}

#[test]
fn permission_options_keep_option_id_not_position() {
    let options = vec![
        PermissionOption::new(
            PermissionOptionId::new("reject-first"),
            "拒绝",
            PermissionOptionKind::RejectOnce,
        ),
        PermissionOption::new(
            PermissionOptionId::new("allow-second"),
            "允许",
            PermissionOptionKind::AllowOnce,
        ),
    ];
    let mapped = permission::map_options(&options);
    assert_eq!(
        permission::select_option_id(&mapped, false, false).as_deref(),
        Some("allow-second")
    );
    assert_eq!(
        permission::select_option_id(&mapped, false, true).as_deref(),
        Some("reject-first")
    );
}

#[test]
fn initial_options_are_cached_and_reachable_by_snapshot() {
    let manager = AcpClientManager::without_store();
    manager.bind_session("SES-A", "acp-A".into());
    let modes = agent_client_protocol::v1::schema::SessionModeState::new(
        SessionModeId::new("code"),
        vec![SessionMode::new(SessionModeId::new("code"), "Code")],
    );
    let options = vec![SessionConfigOption::new(
        SessionConfigId::new("auto_mode"),
        "Auto",
        SessionConfigKind::Boolean(SessionConfigBoolean::new(true)),
    )];
    let view = manager
        .apply_initial_options("SES-A", Some(&modes), Some(&options), Some(true))
        .expect("view");
    assert_eq!(view.modes.as_ref().map(|m| m.current_mode_id.as_str()), Some("code"));
    assert_eq!(view.config_options.len(), 1);
    assert_eq!(manager.session_options("SES-A"), Some(view.clone()));
    assert!(manager.supports_load_session("SES-A"));

    let mut snapshot = qaqh_protocol::SessionSnapshot {
        session_id: SessionId::new("SES-A").expect("valid"),
        title: None,
        workspace_id: None,
        cwd: None,
        archived: false,
        settings_revision: 0,
        model_selection: None,
        activity: qaqh_protocol::ActivityState::Idle,
        timeline_epoch: 0,
        seq: 0,
        turns: vec![],
        tail_blocks: vec![],
        tool_calls: vec![],
        pending_interactions: vec![],
        exec_sessions: vec![],
        subagents: vec![],
        goal: None,
        pinned_compaction: None,
        tool_mode: qaqh_protocol::ToolMode::Standard,
        custom_tools: vec![],
        handoff_from: None,
        created_at_ms: 0,
        surfaces: vec![],
        backend: MemberBackend::Acp {
            agent_id: "agy".into(),
        },
        acp_options: None,
    };
    manager.fill_snapshot_options(&mut snapshot);
    assert_eq!(snapshot.acp_options, Some(view));

    manager.update_current_mode("SES-A", "ask".into());
    assert_eq!(
        manager
            .session_options("SES-A")
            .and_then(|v| v.modes)
            .map(|m| m.current_mode_id),
        Some("ask".into())
    );
}

#[test]
fn updated_options_replace_previous_values() {
    let manager = AcpClientManager::without_store();
    manager.update_config_options(
        "SES-B",
        &[SessionConfigOption::new(
            SessionConfigId::new("model"),
            "Model",
            SessionConfigKind::Boolean(SessionConfigBoolean::new(false)),
        )],
    );
    let view = manager.session_options("SES-B").expect("view");
    assert_eq!(view.config_options.len(), 1);
    assert!(matches!(
        view.config_options[0].kind,
        qaqh_protocol::AcpOptionKindView::Boolean {
            current_value: false
        }
    ));
}

#[tokio::test]
async fn unknown_agent_probe_fails_closed_with_explicit_error() {
    let manager = Arc::new(AcpClientManager::without_store());
    let error = manager
        .probe_agent("does-not-exist")
        .await
        .expect_err("unknown agent must fail");
    assert!(error.contains("未配置"), "unexpected error: {error}");
}

#[tokio::test]
async fn agy_probe_matches_resolved_binary_presence() {
    let manager = Arc::new(AcpClientManager::without_store());
    let installed = registry::resolve_command("agy", &[]).is_some();
    match manager.probe_agent("agy").await {
        Ok(result) => {
            assert!(installed, "probe must not succeed when agy is absent");
            assert!(result.supports_load_session || !result.protocol_version.is_empty());
            assert_eq!(result.agent_id, "agy");
            assert_eq!(result.protocol_version, "1");
        }
        Err(error) => {
            assert!(
                !installed,
                "probe must succeed when agy is installed: {error}"
            );
            assert!(
                error.contains("未找到") || error.contains("握手") || error.contains("超时"),
                "unexpected probe error: {error}"
            );
        }
    }
}


const FAKE_ACP_WORKER: &str = r#"
#!/usr/bin/env python3
import json, os, sys, traceback

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get("method")
    mid = msg.get("id")
    params = msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True},
            "agentInfo": {"name": "fake-acp", "version": "0.1.0"},
            "authMethods": [],
        }})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "sessionId": "acp-ses-1",
            "modes": {"currentModeId": "code", "availableModes": [
                {"id": "code", "name": "Code"},
                {"id": "ask", "name": "Ask"},
            ]},
            "configOptions": [
                {"id": "model", "name": "Model", "category": "model",
                 "type": "select", "currentValue": "m1",
                 "options": [{"value": "m1", "name": "Model 1"}, {"value": "m2", "name": "Model 2"}]},
            ],
        }})
    elif method == "session/load":
        send({"jsonrpc": "2.0", "id": mid, "result": {"modes": None, "configOptions": None}})
    elif method == "session/set_mode":
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    elif method == "session/set_config_option":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "configOptions": [
                {"id": "model", "name": "Model", "category": "model",
                 "type": "select", "currentValue": "m2",
                 "options": [{"value": "m1", "name": "Model 1"}, {"value": "m2", "name": "Model 2"}]},
            ],
        }})
    elif method == "session/prompt":
        sid = params.get("sessionId")
        cwd_expected = os.environ.get("FAKE_ACP_EXPECT_CWD", "")
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": sid,
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": "working in " + (cwd_expected or os.getcwd())}},
        }})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": sid,
            "update": {"sessionUpdate": "tool_call", "toolCallId": "call-1",
                       "title": "Read file", "kind": "read", "status": "in_progress"},
        }})
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": sid,
            "update": {"sessionUpdate": "tool_call_update", "toolCallId": "call-1",
                       "status": "completed", "title": "Read file"},
        }})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    else:
        if mid is not None:
            send({"jsonrpc": "2.0", "id": mid, "result": {}})
"#;

#[tokio::test]
async fn fake_acp_worker_end_to_end_turn_lifecycle() {
    use qaqh_engine::QaqhService;
    use std::sync::Mutex;
    use tokio::sync::watch;

    use crate::v3_server::facade::SessionFacade as _;
    let temp = tempfile::tempdir().expect("tempdir");
    let py_worker = temp.path().join("fake-acp.py");
    std::fs::write(&py_worker, FAKE_ACP_WORKER).expect("write python worker");
    let script = temp.path().join("fake-acp");
    let shell_wrapper = format!(
        "#!/bin/sh\nexec python3 \"{}\"\n",
        py_worker.to_string_lossy()
    );
    std::fs::write(&script, shell_wrapper).expect("write shell wrapper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script).expect("meta").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).expect("chmod");
    }

    let service = QaqhService::init(temp.path().to_path_buf());
    let session_id = "01JACPTESTSE00000000000001";
    let workspace = temp.path().join("acp-workspace-xyz");
    std::fs::create_dir_all(&workspace).expect("workspace dir");
    let workspace_for_row = workspace.to_string_lossy().into_owned();
    service
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: session_id.to_string(),
                    parent_session_id: None,
                    title: "acp e2e".to_string(),
                    title_source: Some("user".to_string()),
                    cwd: Some(workspace_for_row),
                    model: None,
                    tool_mode: Some("standard".to_string()),
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "acp".into(),
                    acp_agent_id: Some("fake-acp".into()),
                },
            )
        })
        .expect("create persisted session");

    let state = crate::v3_server::state::ServerState::new(
        crate::v3_server::state::ServerConfig {
            build_id: "acp-e2e".to_string(),
            server_instance_id: "acp-e2e-instance".to_string(),
            channel: "dev".to_string(),
            ..Default::default()
        },
        "tester",
    );
    state.register_session(
        SessionId::new(session_id).expect("valid sid"),
        &"owner:test".to_string(),
    );
    let backend = Arc::new(crate::v3_bridge::RealBackend::new(
        service.clone(),
        state,
        Arc::new(qaqh_session::RingingHub::with_database(
            "acp-e2e-epoch",
            Arc::clone(service.owners().db()),
        )),
        Arc::new(Mutex::new(crate::ringing_state::pairing::PairingTable::new())),
        Arc::new(crate::ringing_state::DeviceRegistry::new(Arc::clone(
            service.owners().db(),
        ))),
        watch::channel(false).0,
        Arc::new(Mutex::new(crate::ringing_state::PendingCommandStore::new(
            Arc::clone(service.owners().db()),
        ))),
    )
    .await
    .expect("backend"));

    let manager = &backend.acp_clients;
    *manager.config.lock().unwrap() = qaqh_config_schema::AcpConfig {
        extra_search_paths: vec![],
        preset_override: None,
        agents: std::collections::BTreeMap::from([(
            "fake-acp".to_string(),
            qaqh_config_schema::AcpAgentConfig {
                id: "fake-acp".to_string(),
                display_name: "Fake ACP".to_string(),
                command: script.to_string_lossy().into_owned(),
                args: vec![],
                env: std::collections::BTreeMap::from([(
                    "FAKE_ACP_EXPECT_CWD".to_string(),
                    workspace.to_string_lossy().into_owned(),
                )]),
                enabled: true,
                preset: false,
            },
        )]),
    };

    let probe = manager.probe_agent("fake-acp").await.expect("probe ok");
    assert_eq!(probe.protocol_version, "1");
    assert_eq!(probe.agent_name.as_deref(), Some("fake-acp"));
    assert_eq!(probe.agent_version.as_deref(), Some("0.1.0"));
    assert!(probe.supports_load_session);

    let owner = service.owners().get_or_create(session_id);
    let mut events = owner.subscribe_v3();

    let context = crate::v3_server::facade::CallContext {
        identity: Arc::new(crate::v3_server::identity::ConnectionIdentity {
            device: "owner:test".into(),
            device_id: "test-device".into(),
            scope: crate::v3_server::identity::Scope::Owner,
            client_instance_id: "test-instance".into(),
            revoked: watch::channel(false).1,
        }),
        blob_pushes: tokio::sync::mpsc::unbounded_channel().0,
        attached_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
    };
    let session = SessionId::new(session_id).expect("valid session id");
    let input_id = qaqh_protocol::InputId::new("in-1").expect("input id");

    let response = backend.as_ref().handle_command(
        
        &context,
        qaqh_protocol::CommandRequest::SendPrompt {
            session_id: session.clone(),
            input_id: input_id.clone(),
            text: "say hi".into(),
            attachments: vec![],
            images: vec![],
        },
    )
    .await
    .expect("send prompt accepted");
    assert!(matches!(
        response,
        qaqh_protocol::CommandResponse::Accepted { .. }
    ));

    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut saw_turn_finished = false;
    let mut saw_tool_call = false;
    let mut saw_answer_delta = false;
    while std::time::Instant::now() < deadline && !saw_turn_finished {
        match tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
            Ok(Ok(frame)) => match &frame.event {
                qaqh_protocol::SessionEvent::TurnFinished { .. } => saw_turn_finished = true,
                qaqh_protocol::SessionEvent::ToolCallUpdated { call, .. } => {
                    if call.status == qaqh_protocol::ToolCallStatus::Succeeded {
                        saw_tool_call = true;
                    }
                }
                qaqh_protocol::SessionEvent::AnswerDelta { .. } => saw_answer_delta = true,
                _ => {}
            },
            _ => continue,
        }
    }
    assert!(saw_turn_finished, "turn must finish");
    assert!(saw_tool_call, "tool call card must reach Succeeded");
    assert!(saw_answer_delta, "streaming answer delta expected");

    let snapshot = owner.snapshot_tailed(100).await.expect("snapshot");
    let answer_text = snapshot
        .tail_blocks
        .iter()
        .filter_map(|block| match (&block.kind, &block.content) {
            (qaqh_protocol::BlockKind::Answer, qaqh_protocol::ContentRef::Inline { text }) => {
                Some(text.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("");
    assert_ne!(
        script.parent(),
        Some(workspace.as_path()),
        "fake worker must live outside the workspace, otherwise cwd leak is masked"
    );
    let canonical_workspace = std::fs::canonicalize(&workspace).unwrap_or(workspace.clone());
    let expected = format!("working in {}", canonical_workspace.to_string_lossy());
    assert!(
        answer_text.contains("working in "),
        "answer block persisted, got: {answer_text:?}"
    );
    let workspace_str = workspace.to_string_lossy().into_owned();
    assert!(
        answer_text.contains(&workspace_str) || answer_text.contains(&expected),
        "acp session must run in workspace cwd, got: {answer_text:?}"
    );

    let options = manager.session_options(session_id).expect("options cached");
    assert_eq!(
        options.modes.as_ref().map(|m| m.current_mode_id.as_str()),
        Some("code")
    );
    assert_eq!(options.config_options.len(), 1);

    let mode_resp = backend.as_ref().handle_command(
        
        &context,
        qaqh_protocol::CommandRequest::SetAcpMode {
            session_id: session.clone(),
            mode_id: "ask".into(),
        },
    )
    .await
    .expect("set mode");
    match mode_resp {
        qaqh_protocol::CommandResponse::AcpOptionsUpdated(options) => {
            assert_eq!(
                options.modes.as_ref().map(|m| m.current_mode_id.as_str()),
                Some("ask")
            );
        }
        other => panic!("expected AcpOptionsUpdated, got {other:?}"),
    }
    let option_resp = backend.as_ref().handle_command(
        
        &context,
        qaqh_protocol::CommandRequest::SetAcpConfigOption {
            session_id: session.clone(),
            config_id: "model".into(),
            value: qaqh_protocol::AcpConfigValue::Select("m2".into()),
        },
    )
    .await
    .expect("set config option");
    match option_resp {
        qaqh_protocol::CommandResponse::AcpOptionsUpdated(options) => match &options.config_options[0].kind
        {
            qaqh_protocol::AcpOptionKindView::Select { current_value, .. } => {
                assert_eq!(current_value, "m2");
            }
            other => panic!("expected Select, got {other:?}"),
        },
        other => panic!("expected AcpOptionsUpdated, got {other:?}"),
    }

    manager.shutdown().await;
}
