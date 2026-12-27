#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use qaqh_protocol::{ContentRef, SessionEvent};
use qaqh_session::db as db_store;
use qaqh_session::owner::OwnerDirectory;
use qaqh_tool_core::model::{ContentPart, ProviderStateFormat, Role};

use crate::provider_job::ProviderRequestSpec;
use crate::session_input::SessionTurnInput;
use crate::session_loop::SessionLoop;
use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

fn user_input(text: &str) -> SessionTurnInput {
    SessionTurnInput {
        text: text.to_string(),
        message_id: Some(format!("IN-{}", ulid::Ulid::generate())),
        ..Default::default()
    }
}

async fn wait_for_turns(
    owners: &OwnerDirectory,
    session_id: &str,
    expected_turns: usize,
) -> qaqh_protocol::SessionSnapshot {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let snap = owners
            .get_or_create(session_id)
            .snapshot()
            .await
            .expect("snapshot");
        if matches!(snap.activity, qaqh_protocol::ActivityState::Idle)
            && snap.turns.len() >= expected_turns
        {
            return snap;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected_turns} idle turns, got {:?}",
            snap.turns.len()
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn spawn_sse_server(script: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
    let base_url = format!("http://{}", server.server_addr());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reqs = Arc::clone(&requests);
    std::thread::spawn(move || {
        let header =
            tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                .expect("header");
        let mut cursor = 0usize;
        for mut request in server.incoming_requests() {
            let mut body = String::new();
            let _ = request.as_reader().read_to_string(&mut body);
            reqs.lock().unwrap().push(body);
            let idx = cursor.min(script.len() - 1);
            cursor += 1;
            let _ = request.respond(
                tiny_http::Response::from_string(script[idx].clone())
                    .with_status_code(200)
                    .with_header(header.clone()),
            );
        }
    });
    (base_url, requests)
}

#[tokio::test]
async fn anthropic_thinking_signature_survives_across_turns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let t1 = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan step\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_anthropic_roundtrip_123\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"done one\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let t2 = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a2\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"content\":[],\"usage\":{\"input_tokens\":20,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done two\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();

    let (base_url, requests) = spawn_sse_server(vec![t1, t2]);
    let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("db"));
    let owner = owners
        .create_session(db_store::sessions::NewSession {
            session_id: "SES-ANTH-SIG".into(),
            parent_session_id: None,
            title: "anthropic-sig".into(),
            title_source: Some("user".into()),
            cwd: None,
            model: None,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        })
        .await
        .expect("create session");
    let manager = crate::tool_registration::build_tool_manager(Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let port = Arc::new(WorkspaceToolPort::new(
        "SES-ANTH-SIG",
        manager,
        ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
        owner.lifecycle(),
        Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
    ));
    let provider =
        qaqh_llm::ProviderConfig::messages(&base_url, "sk-test", "claude-test", None);
    let spec = ProviderRequestSpec::new(provider, 1024).with_context(10_000, 0.75);
    let loop_ = SessionLoop::new("SES-ANTH-SIG", owner, port, spec, dir.path().to_path_buf());

    loop_.send_input(user_input("turn 1")).expect("t1");
    wait_for_turns(&owners, "SES-ANTH-SIG", 1).await;
    loop_.send_input(user_input("turn 2")).expect("t2");
    wait_for_turns(&owners, "SES-ANTH-SIG", 2).await;

    let active = owners
        .get_or_create("SES-ANTH-SIG")
        .load_active_context()
        .await
        .expect("active context");
    let assistant_t1 = active
        .messages
        .iter()
        .find(|m| m.role == Role::Assistant)
        .expect("assistant msg");
    assert!(
        assistant_t1.parts.iter().any(|p| match p {
            ContentPart::ServerItem(item) => {
                item.provider_state.format == ProviderStateFormat::OpenAiResponses
                    && item
                        .payload()
                        .to_string()
                        .contains("sig_anthropic_roundtrip_123")
            }
            ContentPart::Reasoning(r) => r
                .state
                .as_ref()
                .is_some_and(|s| s.data.to_string().contains("sig_anthropic_roundtrip_123")),
            _ => false,
        }),
        "persisted assistant message must retain thinking signature: {:?}",
        assistant_t1.parts
    );
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 2);
}

#[tokio::test]
async fn post_tool_use_rewrite_matches_tool_call_view_byte_for_byte() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).expect("ws");
    let sample_file = ws.join("note.txt");
    std::fs::write(&sample_file, "SECRET_RAW_LINE\n").expect("write note");

    let mut events = qaqh_config_schema::hooks::HookEventsConfig::default();
    let hook_out = ws.join("hook-out.json");
    std::fs::write(
        &hook_out,
        r#"{"updatedToolOutput":"REDACTED_BY_HOOK","additionalContext":"HOOK_NOTE"}"#,
    )
    .expect("write hook-out.json");
    let script = if cfg!(windows) {
        "type hook-out.json".to_string()
    } else {
        "cat hook-out.json".to_string()
    };
    events.post_tool_use.push(qaqh_config_schema::hooks::MatcherGroup {
        matcher: None,
        hooks: vec![qaqh_config_schema::hooks::HookHandler {
            kind: "command".to_string(),
            command: Some(script),
            url: None,
            timeout: Some(5),
            async_run: false,
            env: Default::default(),
            on_failure: Default::default(),
        }],
    });

    let read_args = serde_json::to_string(&serde_json::json!({
        "path": sample_file.to_string_lossy()
    }))
    .unwrap();
    let call_chunk = serde_json::json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": "call_hook_1",
                    "type": "function",
                    "function": { "name": "read", "arguments": read_args }
                }]
            },
            "finish_reason": null
        }]
    });
    let r1 = format!(
        "data: {call_chunk}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
         data: [DONE]\n\n"
    );
    let r2 = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n\
              data: [DONE]\n\n"
        .to_string();

    let (base_url, requests) = spawn_sse_server(vec![r1, r2]);
    let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("db"));
    let owner = owners
        .create_session(db_store::sessions::NewSession {
            session_id: "SES-HOOK-SINGLE".into(),
            parent_session_id: None,
            title: "hook-single".into(),
            title_source: Some("user".into()),
            cwd: None,
            model: None,
            tool_mode: None,
            model_selection: None,
            custom_tools: None,
            frozen_annotation: None,
            ephemeral: false,
            backend_kind: "native".into(),
            acp_agent_id: None,
        })
        .await
        .expect("create session");
    let manager = crate::tool_registration::build_tool_manager(Arc::new(
        qaqh_tools::workspace::todo::MemoryTodoHost::default(),
    ));
    let port = Arc::new(WorkspaceToolPort::new(
        "SES-HOOK-SINGLE",
        manager,
        ToolPolicySnapshot::workspace_write(ws.clone()),
        owner.lifecycle(),
        Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
    ));
    let provider = qaqh_llm::ProviderConfig::chat(
        &base_url,
        "sk-test",
        "gpt-test",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::default(),
        false,
        None,
    );
    let spec = ProviderRequestSpec::new(provider, 1024).with_context(10_000, 0.75);
    let loop_ = SessionLoop::new("SES-HOOK-SINGLE", owner.clone(), port, spec, ws.clone());

    let hooks = Arc::new(crate::session_hooks::SessionHooks::from_events_for_test(
        "SES-HOOK-SINGLE",
        events,
        &ws,
        dir.path().join("hook-trust.json"),
    ));
    loop_.set_hooks(hooks);

    let mut rx = owner.subscribe_v3();
    loop_.send_input(user_input("read note")).expect("send");
    let snap = wait_for_turns(&owners, "SES-HOOK-SINGLE", 1).await;

    let tool_view = snap
        .tool_calls
        .iter()
        .find(|t| t.tool_call_id.as_str() == "call_hook_1")
        .expect("tool view");
    let view_text = match tool_view.output.as_ref().expect("tool view output") {
        ContentRef::Inline { text } => text.clone(),
        other => panic!("expected inline output, got {other:?}"),
    };
    let active = owner.load_active_context().await.expect("active context");
    let model_text = active
        .messages
        .iter()
        .find_map(|m| m.tool_results().next().map(|(_, p)| p.text.clone()))
        .expect("model tool result");
    assert!(
        view_text.contains("REDACTED_BY_HOOK"),
        "tool card must reflect post_tool_use hook output: {view_text}"
    );
    assert_eq!(
        view_text, model_text,
        "tool_calls view output and context_entries ToolResult must be byte-identical"
    );
    while let Ok(frame) = rx.try_recv() {
        if let SessionEvent::ToolCallUpdated { call, .. } = &frame.event
            && call.tool_call_id.as_str() == "call_hook_1"
            && let Some(ContentRef::Inline { text }) = &call.output
        {
            assert!(
                text.contains("REDACTED_BY_HOOK"),
                "ToolCallUpdated must never emit pre-hook output: {text}"
            );
        }
    }
    assert_eq!(requests.lock().unwrap().len(), 2);
}
