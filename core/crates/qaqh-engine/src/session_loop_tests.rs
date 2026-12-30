#![cfg_attr(not(test), forbid(unsafe_code))]

use std::sync::Arc;

use qaqh_session::owner::OwnerDirectory;

use crate::provider_job::ProviderRequestSpec;
use crate::session_loop::SessionLoop;
use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use qaqh_protocol::ActivityState;
    use qaqh_protocol::{BlockKind, SessionEvent, SessionEventFrame};
    use qaqh_session::db as db_store;
    use qaqh_session::owner::OwnerDirectory;

    use crate::provider_job::ProviderRequestSpec;
    use crate::session_input::{
        InputImage, InterAgentDelivery, InterAgentEnvelope, SessionTurnInput,
    };
    use crate::session_loop::SessionLoop;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn input(text: &str) -> SessionTurnInput {
        SessionTurnInput {
            text: text.to_string(),
            message_id: Some(format!("in-{text}")),
            ..Default::default()
        }
    }

    const CHAT_SSE: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello from loop\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
        "data: [DONE]\n\n",
    );

    static IMAGE_TEST_SERIAL: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    struct ImageTestSerialGuard;

    impl ImageTestSerialGuard {
        fn acquire() -> Self {
            while IMAGE_TEST_SERIAL.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Self
        }
    }

    impl Drop for ImageTestSerialGuard {
        fn drop(&mut self) {
            IMAGE_TEST_SERIAL.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn sse_server() -> (tiny_http::Server, String) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let addr = format!("http://{}", server.server_addr());
        (server, addr)
    }

    fn spawn_sse_script(
        server: tiny_http::Server,
        bodies: Vec<String>,
        captured: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            let mut served = 0usize;
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(request.as_reader(), &mut body);
                captured
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(body);
                let index = served.min(bodies.len().saturating_sub(1));
                let reply = bodies.get(index).cloned().unwrap_or_default();
                served += 1;
                let _ = request
                    .respond(tiny_http::Response::from_string(reply).with_header(header.clone()));
            }
        });
    }

    fn spawn_sse_status_script(
        server: tiny_http::Server,
        script: Vec<(u16, String)>,
        captured: Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            let mut served = 0usize;
            for mut request in server.incoming_requests() {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(request.as_reader(), &mut body);
                captured
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(body);
                let index = served.min(script.len().saturating_sub(1));
                let (status, reply) = script.get(index).cloned().unwrap_or((200, String::new()));
                served += 1;
                let _ = request.respond(
                    tiny_http::Response::from_string(reply)
                        .with_status_code(status)
                        .with_header(header.clone()),
                );
            }
        });
    }

    fn tiny_png() -> Vec<u8> {
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x04, 0x00, 0x00,
            0x00, 0xB5, 0x1C, 0x0C, 0x02, 0x00, 0x00, 0x00, 0x0B, 0x49, 0x44, 0x41, 0x54, 0x78,
            0xDA, 0x63, 0x64, 0x60, 0x00, 0x00, 0x00, 0x06, 0x00, 0x02, 0x30, 0x81, 0xD0, 0x2F,
            0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    async fn test_loop(
        dir: &std::path::Path,
    ) -> (
        Arc<SessionLoop>,
        Arc<OwnerDirectory>,
        tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
    ) {
        test_loop_with_response(dir, CHAT_SSE.to_string()).await
    }

    async fn test_loop_with_response(
        dir: &std::path::Path,
        response: String,
    ) -> (
        Arc<SessionLoop>,
        Arc<OwnerDirectory>,
        tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
    ) {
        let (loop_, owners, rx, _) = test_loop_with_script(dir, vec![(200, response)]).await;
        (loop_, owners, rx)
    }

    async fn test_loop_with_script(
        dir: &std::path::Path,
        script: Vec<(u16, String)>,
    ) -> (
        Arc<SessionLoop>,
        Arc<OwnerDirectory>,
        tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
        Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let owners = Arc::new(OwnerDirectory::open(dir.join("qaqh.db")).expect("open owners db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-LOOP".into(),
                parent_session_id: None,
                title: "loop".into(),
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
        let rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-LOOP",
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let captured: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let (_, base_url) = {
            let (server, addr) = sse_server();
            spawn_sse_status_script(server, script, Arc::clone(&captured));
            ((), addr)
        };
        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );

        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new("SES-LOOP", owner, port, spec, dir.to_path_buf());
        (loop_, owners, rx, captured)
    }

    async fn recv_event(
        rx: &mut tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
    ) -> SessionEvent {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(Ok(frame)) => (*frame).event.clone(),
            Ok(Err(error)) => panic!("event channel: {error}"),
            Err(_) => panic!("event not delivered in time"),
        }
    }

    #[tokio::test]
    async fn loop_runs_a_stop_turn_end_to_end_through_owner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (loop_, owners, mut rx) = test_loop(dir.path()).await;

        loop_.send_input(input("打个招呼")).expect("send input");

        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::TurnStarted { .. }
        ));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::TurnPhaseChanged { .. }
        ));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::ActivityChanged { .. }
        ));
        assert!(matches!(
            recv_event(&mut rx).await,
            SessionEvent::TimelineAppended { .. }
        ));
        let mut saw_delta = false;
        loop {
            match recv_event(&mut rx).await {
                SessionEvent::AnswerDelta { text, .. } => {
                    assert_eq!(text, "hello from loop");
                    saw_delta = true;
                }
                SessionEvent::TimelineAppended { .. } => break,
                other => panic!("unexpected event {other:?}"),
            }
        }
        assert!(saw_delta, "流式增量必须先于 seal");
        match recv_event(&mut rx).await {
            SessionEvent::TurnFinished { terminal, .. } => {
                assert_eq!(terminal, qaqh_protocol::TurnTerminal::Completed);
            }
            other => panic!("expected turn finished, got {other:?}"),
        }

        let owner = owners.get_or_create("SES-LOOP");
        let state = owner.snapshot().await.expect("snapshot");
        assert_eq!(state.turns.len(), 1);
        assert!(state.turns[0].terminal.is_some());
        assert_eq!(state.tail_blocks.len(), 2);
        assert_eq!(state.tail_blocks[0].kind, BlockKind::User);
        assert_eq!(state.tail_blocks[1].kind, BlockKind::Answer);
        assert!(state.tool_calls.is_empty());
        assert_eq!(state.activity, ActivityState::Idle);
        let _ = owners;
    }

    #[tokio::test]
    async fn tool_image_reaches_provider_request_and_replay() {
        let _serial = ImageTestSerialGuard::acquire();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("mkdir data dir");

        unsafe { std::env::set_var("QAQH_DATA_DIR", &data_dir) };

        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let png = tiny_png();
        std::fs::write(ws.join("img.png"), &png).expect("write png");

        let tool_call_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_img\",",
            "\"type\":\"function\",\"function\":{\"name\":\"read_image\",\"arguments\":\"{\\\"path\\\":\\\"img.png\\\"}\"}}]},",
            "\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        let (server, base_url) = sse_server();
        let captured: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        spawn_sse_script(
            server,
            vec![tool_call_sse, CHAT_SSE.to_string()],
            std::sync::Arc::clone(&captured),
        );

        let owners =
            Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owners db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-LOOP".into(),
                parent_session_id: None,
                title: "loop".into(),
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
        let mut rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-LOOP",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new("SES-LOOP", owner, port, spec, dir.path().to_path_buf());

        loop_.send_input(input("读一下这张图")).expect("send input");
        loop {
            match recv_event(&mut rx).await {
                SessionEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }

        let captured = captured.lock().unwrap_or_else(|error| error.into_inner());
        assert!(
            captured.len() >= 2,
            "工具轮必须触发第二次请求，实际 {} 次",
            captured.len()
        );

        let body = &captured[1];
        let tail: String = body
            .chars()
            .skip(body.chars().count().saturating_sub(1500))
            .collect();
        assert!(
            body.contains("iVBORw0KGgo"),
            "第二次请求必须携带 read_image 的像素（PNG base64 前缀）\n请求体（尾 1500 字）: {tail}"
        );
        drop(captured);

        let messages = loop_.assemble_context().await.expect("assemble context");
        let tool_msg = messages
            .iter()
            .find(|message| message.role.is_tool())
            .expect("tool message");
        assert!(matches!(
            &tool_msg.parts[1],
            qaqh_llm::model::ContentPart::ImageRef { bytes_len, sha256, .. }
                if *bytes_len == 92 && sha256.len() == 64
        ));

        unsafe { std::env::remove_var("QAQH_DATA_DIR") };
    }

    #[tokio::test]
    async fn input_images_are_registered_for_read_image_index() {
        let _serial = ImageTestSerialGuard::acquire();
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("mkdir data dir");

        unsafe { std::env::set_var("QAQH_DATA_DIR", &data_dir) };

        let (loop_, _owners, mut rx) = test_loop(dir.path()).await;
        loop_
            .send_input(SessionTurnInput {
                text: "看这张图".to_string(),
                message_id: Some("IN-UPLOAD".to_string()),
                images: vec![InputImage {
                    mime_type: "image/png".to_string(),
                    data: "aW1hZ2U=".to_string(),
                    blob: None,
                }],
                ..Default::default()
            })
            .expect("send input");
        loop {
            match recv_event(&mut rx).await {
                SessionEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }

        let messages = loop_.assemble_context().await.expect("assemble context");
        let user = messages
            .iter()
            .find(|message| message.role == qaqh_llm::Role::User)
            .expect("user message");
        assert!(
            user.parts.iter().any(|block| matches!(
                block,
                qaqh_llm::model::ContentPart::Image { mime_type, data }
                    if mime_type == "image/png" && data == "aW1hZ2U="
            )),
            "上传图必须以 Image 块进入模型上下文（gate 投影为占位符）"
        );
        assert_eq!(
            qaqh_tool_fs::read_image::peek_image("SES-LOOP", 0),
            Some(("image/png".to_string(), "aW1hZ2U=".to_string())),
            "read_image(image_index=0) 必须能取回上传图"
        );

        unsafe { std::env::remove_var("QAQH_DATA_DIR") };
    }

    #[tokio::test]
    async fn cancel_turn_validates_the_target_turn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (loop_, _owners, _rx) = test_loop(dir.path()).await;

        assert!(!loop_.cancel_turn(None));
        assert!(!loop_.cancel_turn(Some("turn_stale")));

        loop_.send_input(input("长回合")).expect("send input");

        for _ in 0..100 {
            if loop_.active_turn().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let turn = loop_.active_turn().expect("active turn");
        assert!(!loop_.cancel_turn(Some("turn_stale")), "错目标不生效");
        assert!(loop_.cancel_turn(Some(&turn)), "匹配目标生效");
    }

    #[tokio::test]
    async fn turn_cancel_during_permission_cancels_interaction_and_tool_call() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tool_args = serde_json::json!({
            "cmd": "echo permission-cancel-smoke",
            "escalate_reason": "test turn cancel during permission wait"
        });
        let tool_call = serde_json::json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call-permission-cancel",
                        "type": "function",
                        "function": {
                            "name": "exec_command",
                            "arguments": tool_args.to_string()
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let tool_calls_done = serde_json::json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        });
        let response = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            tool_call, tool_calls_done
        );
        let (loop_, owners, _rx) = test_loop_with_response(dir.path(), response).await;
        loop_.send_input(input("触发权限等待")).expect("send input");

        let owner = owners.get_or_create("SES-LOOP");
        let mut waiting = None;
        for _ in 0..500 {
            let state = owner.snapshot().await.expect("snapshot");
            let value = serde_json::to_value(state).expect("serialize snapshot");
            if value["activity"] == "waiting_user"
                && value["pending_interactions"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                waiting = Some(value);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let waiting = waiting.expect("exec permission should be waiting for the user");
        assert_eq!(waiting["pending_interactions"][0]["kind"], "Permission");
        assert_eq!(waiting["tool_calls"][0]["status"], "AwaitingInteraction");

        let turn_id = waiting["turns"]
            .as_array()
            .expect("turns")
            .iter()
            .rev()
            .find(|turn| turn["terminal"].is_null())
            .and_then(|turn| turn["turn_id"].as_str())
            .expect("active turn id")
            .to_string();

        assert!(loop_.cancel_turn(Some(&turn_id)));
        let mut settled = None;
        let mut last_state = serde_json::Value::Null;
        for _ in 0..500 {
            let state = owner.snapshot().await.expect("snapshot");
            let value = serde_json::to_value(state).expect("serialize snapshot");
            last_state = value.clone();
            let turn_cancelled = value["turns"][0]["terminal"]["cancelled"].is_object();
            let call_cancelled = value["tool_calls"][0]["status"] == "Cancelled";
            if turn_cancelled && call_cancelled {
                settled = Some(value);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let settled = settled.unwrap_or_else(|| {
            panic!("turn and waiting tool call should settle as cancelled: {last_state}")
        });
        assert_eq!(settled["activity"], "idle");
        assert!(settled["exec_sessions"].as_array().unwrap().is_empty());
        assert_eq!(settled["tool_calls"][0]["status"], "Cancelled");
    }

    #[tokio::test]
    async fn provider_empty_stream_finishes_turn_as_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (loop_, owners, _rx) =
            test_loop_with_response(dir.path(), "data: [DONE]\n\n".to_string()).await;
        loop_
            .send_input(input("触发 provider 失败"))
            .expect("send input");

        let owner = owners.get_or_create("SES-LOOP");
        let mut failed = None;
        for _ in 0..500 {
            let state = owner.snapshot().await.expect("snapshot");
            let value = serde_json::to_value(state).expect("serialize snapshot");
            if value["turns"][0]["terminal"]["failed"].is_object() {
                failed = Some(value);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let failed = failed.expect("provider failure should finish the turn as failed");
        assert_eq!(failed["activity"], "idle");
        let terminal = &failed["turns"][0]["terminal"]["failed"];
        assert_eq!(terminal["code"], "provider_failed");
        assert!(
            terminal["message"]
                .as_str()
                .is_some_and(|message| message.contains("upstream closed stream")),
            "失败必须携带真实原因: {terminal}"
        );
    }

    #[tokio::test]
    async fn input_metadata_and_images_reach_timeline_and_model_context() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (loop_, owners, _rx) = test_loop(dir.path()).await;
        loop_
            .send_input(SessionTurnInput {
                text: "result from child".to_string(),
                message_id: Some("msg-1".to_string()),
                as_system: true,
                images: vec![InputImage {
                    mime_type: "image/png".to_string(),
                    data: "aW1hZ2U=".to_string(),
                    blob: None,
                }],
                inter_agent: Some(InterAgentEnvelope {
                    message_id: "msg-1".to_string(),
                    root_session_id: "SES-ROOT".to_string(),
                    author: "/root".to_string(),
                    recipient: "/root/child".to_string(),
                    other_recipients: vec![],
                    task_id: Some("task-1".to_string()),
                    reply_to: None,
                    causation_id: None,
                    delivery: InterAgentDelivery::Queue,
                    created_at_ms: 1,
                }),
                subagent_terminal: Some(qaqh_protocol::SubagentTerminalView {
                    child_session_id: qaqh_protocol::SessionId::new("SES-CHILD")
                        .expect("child session id"),
                    parent_call_id: qaqh_protocol::ToolCallId::new("call-1")
                        .expect("parent call id"),
                    terminal: qaqh_protocol::SubagentTerminalKind::Completed,
                }),
                ..Default::default()
            })
            .expect("send input");

        let owner = owners.get_or_create("SES-LOOP");
        for _ in 0..100 {
            if !owner
                .snapshot()
                .await
                .expect("snapshot")
                .tail_blocks
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let state = owner.snapshot().await.expect("snapshot");
        assert!(!state.tail_blocks.is_empty(), "input must be persisted");
        let block = &state.tail_blocks[0];
        assert_eq!(block.kind, BlockKind::User);
        assert_eq!(
            block.content,
            qaqh_protocol::ContentRef::Inline {
                text: "result from child".into(),
            }
        );
        assert_eq!(block.images.len(), 1);
        let stored_inter_agent = block.inter_agent.as_ref().expect("inter agent view");
        assert_eq!(stored_inter_agent.message_id, "msg-1");
        assert_eq!(stored_inter_agent.root_session_id.as_str(), "SES-ROOT");
        assert_eq!(stored_inter_agent.recipient, "/root/child");
        assert_eq!(stored_inter_agent.task_id.as_deref(), Some("task-1"));
        let stored_terminal = block.subagent_terminal.as_ref().expect("terminal view");
        assert_eq!(stored_terminal.child_session_id.as_str(), "SES-CHILD");
        assert_eq!(stored_terminal.parent_call_id.as_str(), "call-1");
        assert!(matches!(
            stored_terminal.terminal,
            qaqh_protocol::SubagentTerminalKind::Completed
        ));
        assert_eq!(block.actor, Some(qaqh_protocol::BlockActor::System));

        let messages = loop_.assemble_context().await.expect("assemble context");
        let system_input = messages
            .iter()
            .find(|message| message.role == qaqh_llm::Role::User)
            .expect("system actor 输入必须以 user 角色到达 provider 上下文");
        assert!(matches!(
            system_input.parts.as_slice(),
            [
                qaqh_llm::model::ContentPart::Text { text, .. },
                qaqh_llm::model::ContentPart::Image { mime_type, data }
            ] if text == "result from child" && mime_type == "image/png" && data == "aW1hZ2U="
        ));
    }

    #[tokio::test]
    async fn provider_requests_are_pure_append_with_no_tampering() {
        const A: &str = "ALPHA-SENTINEL-SEQ01";
        const B: &str = "BRAVO-SENTINEL-SEQ02";
        const C: &str = "CHARLIE-SENTINEL-SEQ03";
        const TOOL: &str = "TOOLCALL-INTRUSIVE-SEQ04";
        const REMINDER: &str = "CTXWINDOW-INTRUSIVE-SEQ05";
        const GOAL: &str = "GOALINJECT-INTRUSIVE-SEQ06";

        fn text_msg(role: &str, text: &str) -> qaqh_llm::model::Message {
            qaqh_llm::model::Message {
                msg_id: None,
                role: qaqh_llm::Role::from_name(role),
                name: None,
                parts: vec![qaqh_llm::model::ContentPart::Text {
                    text: text.into(),
                    provider_state: None,
                }],
            }
        }

        fn wire_text(message: &serde_json::Value) -> String {
            match message.get("content") {
                Some(serde_json::Value::String(text)) => text.clone(),
                Some(serde_json::Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(|text| text.as_str()))
                    .collect(),
                _ => String::new(),
            }
        }

        fn collect_strings(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::String(text) => out.push(text.clone()),
                serde_json::Value::Array(items) => {
                    for item in items {
                        collect_strings(item, out);
                    }
                }
                serde_json::Value::Object(map) => {
                    for (_, item) in map {
                        collect_strings(item, out);
                    }
                }
                _ => {}
            }
        }

        let (server, base_url) = sse_server();
        let captured: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        spawn_sse_script(
            server,
            vec![CHAT_SSE.to_string(), CHAT_SSE.to_string()],
            Arc::clone(&captured),
        );

        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

        let first: Vec<qaqh_llm::model::Message> = vec![
            text_msg("user", A),
            text_msg("user", B),
            text_msg("user", C),
        ];
        let outcome1 = crate::provider_job::run_round(
            spec.clone(),
            first.clone(),
            "SES-APPEND".into(),
            cancel_rx.clone(),
            None,
            None,
        )
        .await;
        assert!(
            outcome1.error.is_none(),
            "第一次请求必须真实出发: {:?}",
            outcome1.error
        );

        let mut second = first.clone();
        second.push(qaqh_llm::model::Message {
            msg_id: None,
            role: qaqh_llm::Role::Assistant,
            name: None,
            parts: vec![qaqh_llm::model::ContentPart::tool_use(
                "call-append",
                "read_image",
                serde_json::json!({ "path": TOOL }),
            )],
        });

        second.push(qaqh_llm::model::Message {
            msg_id: None,
            role: qaqh_llm::Role::Tool,
            name: None,
            parts: vec![qaqh_llm::model::ContentPart::ToolResult {
                tool_use_id: "call-append".into(),
                name: None,
                result: qaqh_tools::workspace::execution::wire_tool_result(TOOL, true),
            }],
        });
        second.push(text_msg("user", REMINDER));
        second.push(text_msg("user", GOAL));

        let outcome2 = crate::provider_job::run_round(
            spec,
            second.clone(),
            "SES-APPEND".into(),
            cancel_rx,
            None,
            None,
        )
        .await;
        assert!(
            outcome2.error.is_none(),
            "第二次请求必须真实出发: {:?}",
            outcome2.error
        );

        let bodies = captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        assert_eq!(
            bodies.len(),
            2,
            "必须恰好两次出站请求，实际 {} 次",
            bodies.len()
        );
        let parsed: Vec<serde_json::Value> = bodies
            .iter()
            .map(|body| serde_json::from_str(body).expect("请求体必须是 JSON"))
            .collect();
        let messages: Vec<&Vec<serde_json::Value>> = parsed
            .iter()
            .map(|body| {
                body.get("messages")
                    .and_then(|value| value.as_array())
                    .expect("请求体必须含 messages 数组")
            })
            .collect();

        assert_eq!(
            messages[0].len(),
            3,
            "第一次请求不应夹带其他消息: {}",
            bodies[0]
        );
        for (index, sentinel) in [A, B, C].iter().enumerate() {
            assert_eq!(
                messages[0][index]["role"], "user",
                "第 {index} 条角色被改写"
            );
            assert_eq!(
                &wire_text(&messages[0][index]),
                sentinel,
                "第 {index} 条消息出站后被改写（A'/B'）: {}",
                bodies[0]
            );
        }

        assert!(
            messages[1].len() > messages[0].len(),
            "第二次请求必须严格追加，实际长度 {} -> {}",
            messages[0].len(),
            messages[1].len()
        );
        assert_eq!(
            &messages[1][..messages[0].len()],
            messages[0].as_slice(),
            "第二次请求的前缀（A+B+C）被篡改：{}",
            bodies[1]
        );

        for (round, body) in parsed.iter().enumerate() {
            let mut strings = Vec::new();
            collect_strings(body, &mut strings);
            for sentinel in [A, B, C] {
                let exact = strings.iter().filter(|text| *text == sentinel).count();
                assert_eq!(
                    exact,
                    1,
                    "第 {} 次请求：{sentinel} 必须原样出现恰好一次，实际 {exact}",
                    round + 1
                );
                let mutated: Vec<&String> = strings
                    .iter()
                    .filter(|text| text.contains(sentinel) && *text != sentinel)
                    .collect();
                assert!(
                    mutated.is_empty(),
                    "第 {} 次请求：发现 {sentinel} 的篡改变体（A'/B'）: {mutated:?}",
                    round + 1
                );
            }
        }

        let mut second_strings = Vec::new();
        collect_strings(&parsed[1], &mut second_strings);
        for sentinel in [REMINDER, GOAL] {
            assert_eq!(
                second_strings
                    .iter()
                    .filter(|text| *text == sentinel)
                    .count(),
                1,
                "侵入消息 {sentinel} 必须原样追加且不被改写: {}",
                bodies[1]
            );
        }
        assert!(
            second_strings.iter().any(|text| text.contains(TOOL)),
            "工具调用/回执必须把 {TOOL} 逐字节带上: {}",
            bodies[1]
        );
    }
    #[tokio::test]
    async fn retry_layer_retries_a_rate_limited_provider_and_finishes_the_turn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rate_limited = concat!(
            "{\"error\":{\"message\":\"rate limit exceeded\",\"type\":\"rate_limit_error\"}}"
        );
        let (loop_, _owners, _rx, captured) = test_loop_with_script(
            dir.path(),
            vec![(429, rate_limited.to_string()), (200, CHAT_SSE.to_string())],
        )
        .await;

        loop_
            .send_input(input("重试一次就该成功"))
            .expect("send input");

        for _ in 0..200 {
            if loop_.active_turn().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(loop_.active_turn().is_none(), "回合必须收口");

        let requests = captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        assert_eq!(requests.len(), 2, "429 后必须真实重发一次: {requests:?}");
    }

    #[tokio::test]
    async fn tool_rounds_emit_context_usage_observed_and_reasoning_usage_before_http_429() {
        let dir = tempfile::tempdir().expect("tempdir");
        let round1_sse = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"先定标题"},"finish_reason":null}]}),
            serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_t1","type":"function","function":{"name":"set_title","arguments":"{\"title\":\"t1\"}"}}]},"finish_reason":null}]}),
            serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110,"prompt_cache_hit_tokens":60,"prompt_cache_miss_tokens":40}}),
        );
        let round2_sse = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_t2","type":"function","function":{"name":"set_title","arguments":"{\"title\":\"t2\"}"}}]},"finish_reason":null}]}),
            serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":180,"completion_tokens":12,"total_tokens":192,"prompt_cache_hit_tokens":120,"prompt_cache_miss_tokens":60}}),
        );
        let rate_limited = r#"{"error":{"message":"rate limit","code":429}}"#.to_string();
        let (loop_, _owners, mut rx, _captured) = test_loop_with_script(
            dir.path(),
            vec![
                (200, round1_sse),
                (200, round2_sse),
                (429, rate_limited.clone()),
                (429, rate_limited),
            ],
        )
        .await;

        loop_
            .send_input(input("连续工具调用后遇到 429"))
            .expect("send input");

        let mut observed_inputs = Vec::new();
        let mut observed_cached = Vec::new();
        let mut reasoning_block_input = None;
        let turn_usage_input;
        loop {
            match recv_event(&mut rx).await {
                SessionEvent::ContextUsageObserved { usage, .. } => {
                    observed_inputs.push(usage.input_tokens);
                    observed_cached.push(usage.cached_input_tokens);
                }
                SessionEvent::TimelineAppended { block, .. }
                    if block.kind == BlockKind::Reasoning =>
                {
                    reasoning_block_input = block.usage.map(|u| u.input_tokens);
                }
                SessionEvent::TurnFinished {
                    terminal: qaqh_protocol::TurnTerminal::Failed { code, .. },
                    usage,
                    ..
                } => {
                    assert_eq!(code, "provider_failed");
                    turn_usage_input = Some(usage.input_tokens);
                    break;
                }
                _ => {}
            }
        }

        assert_eq!(
            observed_inputs,
            vec![100, 180],
            "每次工具调用返回后必须立即推送单次上下文用量"
        );
        assert_eq!(observed_cached, vec![Some(60), Some(120)]);
        assert_eq!(
            reasoning_block_input,
            Some(100),
            "无正文 Answer 时 Reasoning 块必须保留单轮 usage 供快照复原"
        );
        assert_eq!(
            turn_usage_input,
            Some(280),
            "TurnFinished.usage 保持回合累加口径（不得与单轮上下文混淆）"
        );
    }
}

#[cfg(test)]
mod handoff_tests {

    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::session_input::SessionTurnInput;
    use qaqh_session::db as db_store;
    use qaqh_session::owner::OwnerDirectory;

    use crate::handoff::{self, FOLD_NOTE};
    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::SessionLoop;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    static QAQH_DATA_DIR_LOCK: Mutex<()> = Mutex::new(());

    struct Harness {
        loop_: Arc<SessionLoop>,
        owners: Arc<OwnerDirectory>,
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn tool_call_body(
        name: &str,
        args: &serde_json::Value,
        id: &str,
        usage: &serde_json::Value,
    ) -> String {
        let call = serde_json::json!({"choices":[{"index":0,"delta":{"role":"assistant",
            "tool_calls":[{"index":0,"id":id,"type":"function",
            "function":{"name":name,"arguments":args.to_string()}}]},"finish_reason":null}]});
        let done = serde_json::json!({"choices":[{"index":0,"delta":{},
            "finish_reason":"tool_calls"}],"usage": usage});
        format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", call, done)
    }

    fn text_body(text: &str) -> String {
        let head = serde_json::json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
        let done = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
        format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", head, done)
    }

    fn text_with_usage(text: &str, usage: &serde_json::Value) -> String {
        let head = serde_json::json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]});
        let done = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage": usage});
        format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", head, done)
    }

    fn cache_usage() -> serde_json::Value {
        serde_json::json!({"prompt_tokens":60,"completion_tokens":5,"total_tokens":65,
            "prompt_cache_hit_tokens":900,"prompt_cache_miss_tokens":60})
    }

    async fn harness(
        dir: &std::path::Path,
        script: Vec<(u16, String)>,
        tools: Vec<qaqh_tool_core::ToolDef>,
        window: u32,
        threshold: f64,
    ) -> Harness {
        harness_titled(
            dir,
            script,
            tools,
            window,
            threshold,
            "handoff",
            Some("user"),
        )
        .await
    }

    async fn harness_titled(
        dir: &std::path::Path,
        script: Vec<(u16, String)>,
        tools: Vec<qaqh_tool_core::ToolDef>,
        window: u32,
        threshold: f64,
        title: &str,
        title_source: Option<&str>,
    ) -> Harness {
        let owners = Arc::new(OwnerDirectory::open(dir.join("qaqh.db")).expect("open owners db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-HANDOFF".into(),
                parent_session_id: None,
                title: title.into(),
                title_source: title_source.map(str::to_string),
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
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-HANDOFF",
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", server.server_addr());
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let script = Arc::new(Mutex::new(script));
            let cursor = Arc::new(Mutex::new(0usize));
            let requests = Arc::clone(&requests);
            std::thread::spawn(move || {
                let header =
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                        .expect("header");
                for request in server.incoming_requests() {
                    let mut request = request;
                    let mut body = String::new();
                    let _ = request.as_reader().read_to_string(&mut body);
                    requests.lock().unwrap().push(body);

                    let (status, payload) = {
                        let script = script.lock().unwrap();
                        let mut cursor = cursor.lock().unwrap();
                        let index = (*cursor).min(script.len() - 1);
                        *cursor += 1;
                        script[index].clone()
                    };
                    let _ = request.respond(
                        tiny_http::Response::from_string(payload)
                            .with_status_code(status)
                            .with_header(header.clone()),
                    );
                }
            });
        }
        let provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        let spec = ProviderRequestSpec::new(provider, 1024)
            .with_context(window, threshold)
            .with_tools(tools);
        let loop_ = SessionLoop::new("SES-HANDOFF", owner, port, spec, dir.to_path_buf());
        Harness {
            loop_,
            owners,
            base_url,
            requests,
        }
    }

    fn input(text: &str) -> SessionTurnInput {
        SessionTurnInput {
            text: text.to_string(),
            message_id: Some(format!("in-{text}")),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn activity_emissions_cover_running_waitinguser_cancelling_idle() {
        use qaqh_protocol::{ActivityState, PermissionGrantScope};

        let dir = tempfile::tempdir().expect("tempdir");

        let tool_call = serde_json::json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call-permission-cancel",
                        "type": "function",
                        "function": {
                            "name": "exec_command",
                            "arguments": serde_json::json!({
                                "cmd": "echo activity-emission-smoke",
                                "escalate_reason": "activity emission coverage"
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let tool_calls_done = serde_json::json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        });
        let first_round = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            tool_call, tool_calls_done
        );
        let h = harness(
            dir.path(),
            vec![
                (200, first_round),
                (200, text_body("首轮收官")),
                (500, "upstream unavailable".to_string()),
            ],
            Vec::new(),
            10_000,
            0.5,
        )
        .await;

        let events: Arc<std::sync::Mutex<Vec<(ActivityState, Option<String>)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        h.loop_.set_activity_out(Some({
            let events = Arc::clone(&events);
            Arc::new(
                move |state: ActivityState, turn_id: Option<&qaqh_protocol::TurnId>| {
                    events
                        .lock()
                        .unwrap()
                        .push((state, turn_id.map(|turn| turn.as_str().to_string())));
                },
            )
        }));
        h.loop_
            .send_input(input("触发权限等待"))
            .expect("send input");

        let mut turn1: Option<String> = None;
        for _ in 0..500 {
            let snapshot = events.lock().unwrap().clone();
            if let Some((_, Some(tid))) = snapshot
                .iter()
                .rev()
                .find(|(state, _)| *state == ActivityState::WaitingUser)
            {
                turn1 = Some(tid.clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let turn1 = turn1.expect("WaitingUser 必须被发射");
        assert!(
            h.loop_.respond_permission(
                "call-permission-cancel",
                crate::session_loop::PermissionAnswer {
                    approved: true,
                    trust_folder: false,
                    scope: PermissionGrantScope::Once,
                },
            ),
            "权限应答槽必须在场"
        );

        for _ in 0..500 {
            let snapshot = events.lock().unwrap().clone();
            if matches!(snapshot.last(), Some((ActivityState::Idle, Some(tid))) if *tid == turn1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        h.loop_
            .send_input(input("第二轮开跑即取消"))
            .expect("send input 2");
        let mut turn2: Option<String> = None;
        for _ in 0..500 {
            let snapshot = events.lock().unwrap().clone();
            if let Some((ActivityState::Running, Some(tid))) =
                snapshot.iter().rev().find(|(state, tid)| {
                    *state == ActivityState::Running && tid.as_deref() != Some(turn1.as_str())
                })
            {
                turn2 = Some(tid.clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let turn2 = turn2.expect("第二回合 Running 必须携带新 turn_id");
        assert!(h.loop_.cancel_turn(Some(&turn2)), "第二回合取消必须命中");
        for _ in 0..500 {
            let snapshot = events.lock().unwrap().clone();
            if snapshot.len() >= 7 && matches!(snapshot.last(), Some((ActivityState::Idle, _))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let seq = events.lock().unwrap().clone();
        let states: Vec<ActivityState> = seq.iter().map(|(state, _)| *state).collect();
        assert_eq!(
            states,
            vec![
                ActivityState::Running,
                ActivityState::WaitingUser,
                ActivityState::Running,
                ActivityState::Idle,
                ActivityState::Running,
                ActivityState::Cancelling,
                ActivityState::Idle,
            ],
            "活动迁移序列必须完整: {seq:?}"
        );
        assert!(
            seq.iter().all(|(_, tid)| tid.is_some()),
            "turn_id 全程在场: {seq:?}"
        );
        for (idx, (state, tid)) in seq.iter().enumerate() {
            let expected = if idx < 4 { &turn1 } else { &turn2 };
            assert_eq!(
                tid.as_deref(),
                Some(expected.as_str()),
                "迁移 {idx} ({state:?}) turn_id 与所属回合一致"
            );
        }
    }

    async fn wait_until(
        owners: &OwnerDirectory,
        pred: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let owner = owners.get_or_create("SES-HANDOFF");
        for _ in 0..800 {
            let value = serde_json::to_value(owner.snapshot().await.expect("snapshot"))
                .expect("serialize snapshot");
            if pred(&value) {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("条件未在时限内成立");
    }

    fn idle_with_turns(value: &serde_json::Value) -> bool {
        value["activity"] == "idle"
            && value["turns"]
                .as_array()
                .and_then(|turns| turns.last())
                .is_some_and(|turn| !turn["terminal"].is_null())
    }

    fn timeline_tool_result(value: &serde_json::Value) -> String {
        value["tail_blocks"]
            .as_array()
            .expect("tail blocks")
            .iter()
            .filter(|entry| entry["kind"] == "ToolResult")
            .map(|entry| {
                entry["content"]["inline"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn handoff_ends_the_turn_and_persists_the_durable_fact() {
        let _env_guard = QAQH_DATA_DIR_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("QAQH_DATA_DIR");

        unsafe { std::env::set_var("QAQH_DATA_DIR", dir.path().join("root")) };

        let doc = serde_json::json!({
            "handoff_doc": "## 待决\n- 下一步查 SIWC 窗口来源",
            "work_summary": "交接测试"
        });
        let h = harness(
            dir.path(),
            vec![(
                200,
                tool_call_body("handoff", &doc, "call-h1", &cache_usage()),
            )],
            vec![handoff::tool_def()],
            10_000,
            0.5,
        )
        .await;
        h.loop_.send_input(input("开始干活")).expect("send input");

        let state = wait_until(&h.owners, idle_with_turns).await;
        assert_eq!(
            state["turns"][0]["terminal"], "completed",
            "交接只能报 completed 终态"
        );
        assert_eq!(state["tool_calls"][0]["status"], "Succeeded");
        let stored = timeline_tool_result(&state);
        assert!(
            stored.contains("\"handed_off\":true"),
            "机器面必须入库: {stored}"
        );
        assert_eq!(
            h.requests.lock().unwrap().len(),
            1,
            "交接后不得再向模型回传"
        );

        let mirror = dir
            .path()
            .join("root")
            .join("sessions")
            .join("SES-HANDOFF")
            .join("handoff");
        let written: Vec<_> = std::fs::read_dir(&mirror)
            .expect("镜像目录必须存在")
            .flatten()
            .collect();
        assert_eq!(written.len(), 1, "一次交接只写一份镜像");
        let content = std::fs::read_to_string(written[0].path()).expect("read mirror");
        assert!(content.contains("交接测试"));
        assert!(content.contains("查 SIWC 窗口来源"));
        assert!(content.contains("上下文占用"));

        match previous {
            Some(value) => unsafe { std::env::set_var("QAQH_DATA_DIR", value) },

            None => unsafe { std::env::remove_var("QAQH_DATA_DIR") },
        }
    }

    #[tokio::test]
    async fn handoff_with_missing_doc_fails_loudly_and_keeps_the_loop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let usage = serde_json::json!({"prompt_tokens":10,"completion_tokens":1,"total_tokens":11});
        let bad = tool_call_body(
            "handoff",
            &serde_json::json!({ "work_summary": "只写了一句话" }),
            "call-h2",
            &usage,
        );
        let h = harness(
            dir.path(),
            vec![(200, bad), (200, text_body("明白，我不交空文档"))],
            vec![handoff::tool_def()],
            10_000,
            0.95,
        )
        .await;
        h.loop_
            .send_input(input("交接但忘了正文"))
            .expect("send input");

        let state = wait_until(&h.owners, idle_with_turns).await;
        let stored = timeline_tool_result(&state);
        assert!(
            stored.contains("缺少 `handoff_doc`"),
            "缺字段必须响亮报错并入库: {stored}"
        );
        assert_eq!(h.requests.lock().unwrap().len(), 2, "报错后必须继续推进");
        assert!(
            serde_json::to_string(&state)
                .unwrap()
                .contains("明白，我不交空文档"),
            "第二轮的回答要留在会话里"
        );
    }

    #[tokio::test]
    async fn handoff_seal_drops_queued_inputs_instead_of_spawning_ghost_turns() {
        let _env_guard = QAQH_DATA_DIR_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("QAQH_DATA_DIR");

        unsafe { std::env::set_var("QAQH_DATA_DIR", dir.path().join("root")) };

        let doc = serde_json::json!({
            "handoff_doc": "## 待决\n- 幽灵回合反证",
            "work_summary": "封箱闭门"
        });

        let h = harness(
            dir.path(),
            vec![
                (
                    200,
                    tool_call_body("handoff", &doc, "call-ghost", &cache_usage()),
                ),
                (200, text_body("幽灵回合不该跑到我")),
            ],
            vec![handoff::tool_def()],
            10_000,
            0.5,
        )
        .await;

        h.loop_
            .send_input(SessionTurnInput {
                text: "封箱前排队的输入".to_string(),
                message_id: Some("in-queued-before-seal".to_string()),
                input_purpose: qaqh_protocol::InputPurpose::QueueOnly,
                ..Default::default()
            })
            .expect("queue before first turn");
        h.loop_.send_input(input("触发交接")).expect("send input");

        let _ = wait_until(&h.owners, idle_with_turns).await;

        tokio::time::sleep(Duration::from_millis(500)).await;
        let owner = h.owners.get_or_create("SES-HANDOFF");
        let state = serde_json::to_value(owner.snapshot().await.expect("snapshot"))
            .expect("serialize snapshot");
        assert_eq!(
            state["turns"].as_array().map(Vec::len),
            Some(1),
            "封箱后不得在死线开幽灵回合: {state}"
        );
        assert_eq!(
            h.requests.lock().unwrap().len(),
            1,
            "封箱闭门后不得再向模型发请求"
        );

        match previous {
            Some(value) => unsafe { std::env::set_var("QAQH_DATA_DIR", value) },

            None => unsafe { std::env::remove_var("QAQH_DATA_DIR") },
        }
    }

    #[tokio::test]
    async fn drained_queue_only_head_opens_the_next_turn() {
        let dir = tempfile::tempdir().expect("tempdir");

        let h = harness(
            dir.path(),
            vec![
                (200, text_body("第一回合完成")),
                (200, text_body("排水的 queue_only 输入跑到我这里")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;

        h.loop_
            .send_input(SessionTurnInput {
                text: "排队等待回合边界的输入".to_string(),
                message_id: Some("in-queue-only-drain".to_string()),
                input_purpose: qaqh_protocol::InputPurpose::QueueOnly,
                ..Default::default()
            })
            .expect("queue-only before first turn");
        assert!(
            h.loop_.runtime.lock().unwrap().is_none(),
            "空闲 QueueOnly 不得分配悬空 TurnRuntime"
        );
        assert!(
            !h.loop_.turn_inflight(),
            "空闲 QueueOnly 不得把回合循环标成在飞"
        );
        h.loop_
            .send_input(input("触发第一回合"))
            .expect("send input");

        let value = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && value["turns"]
                    .as_array()
                    .is_some_and(|turns| turns.len() >= 2)
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            2,
            "排水的 queue_only 队首必须升格开第二回合: {value}"
        );
        assert!(
            serde_json::to_string(&value)
                .expect("serialize snapshot")
                .contains("排队等待回合边界的输入"),
            "queue_only 文本必须作为第二回合输入落库"
        );
    }

    #[tokio::test]
    async fn session_title_sets_business_row_and_stays_declared_for_revision() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc = serde_json::json!({ "title": "daemon 启动崩溃排查" });
        let h = harness_titled(
            dir.path(),
            vec![
                (
                    200,
                    tool_call_body("set_title", &doc, "call-t1", &cache_usage()),
                ),
                (200, text_body("命名完成，继续干活")),
            ],
            vec![crate::session_title::tool_def()],
            10_000,
            0.0,
            "",
            None,
        )
        .await;
        h.loop_
            .send_input(input("排查 daemon 崩溃"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle" && value["title"] == "daemon 启动崩溃排查"
        })
        .await;
        assert!(
            timeline_tool_result(&state).contains("daemon 启动崩溃排查"),
            "回执必须入库: {state}"
        );

        let source: String = h
            .owners
            .db()
            .read_blocking(|conn| {
                conn.query_row(
                    "SELECT title_source FROM sessions WHERE session_id = 'SES-HANDOFF'",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("read title_source");
        assert_eq!(source, "auto");

        let requests = h.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        let declared = |body: &str| -> Vec<String> {
            serde_json::from_str::<serde_json::Value>(body)
                .expect("request body json")
                .get("tools")
                .and_then(|tools| tools.as_array())
                .map(|tools| {
                    tools
                        .iter()
                        .map(|tool| tool["function"]["name"].as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(declared(&requests[0]).contains(&"set_title".to_string()));
        assert!(
            declared(&requests[1]).contains(&"set_title".to_string()),
            "auto 标题落笔后工具必须留在声明面以供修订: {:?}",
            declared(&requests[1])
        );
    }

    #[tokio::test]
    async fn session_title_regenerates_when_task_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = serde_json::json!({ "title": "旧任务排查" });
        let new = serde_json::json!({ "title": "新任务排查" });
        let h = harness_titled(
            dir.path(),
            vec![
                (
                    200,
                    tool_call_body("set_title", &old, "call-t1", &cache_usage()),
                ),
                (
                    200,
                    tool_call_body("set_title", &new, "call-t2", &cache_usage()),
                ),
                (200, text_body("改题完成")),
            ],
            vec![crate::session_title::tool_def()],
            10_000,
            0.0,
            "",
            None,
        )
        .await;
        h.loop_.send_input(input("任务变了")).expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle" && value["title"] == "新任务排查"
        })
        .await;
        assert!(
            timeline_tool_result(&state).contains("新任务排查"),
            "修订回执必须入库: {state}"
        );
        let source: String = h
            .owners
            .db()
            .read_blocking(|conn| {
                conn.query_row(
                    "SELECT title_source FROM sessions WHERE session_id = 'SES-HANDOFF'",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("read title_source");
        assert_eq!(source, "auto");
        let requests = h.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        for body in &requests {
            let names: Vec<String> = serde_json::from_str::<serde_json::Value>(body)
                .expect("request body json")
                .get("tools")
                .and_then(|tools| tools.as_array())
                .map(|tools| {
                    tools
                        .iter()
                        .map(|tool| tool["function"]["name"].as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default();
            assert!(
                names.contains(&"set_title".to_string()),
                "每轮都应声明: {names:?}"
            );
        }
    }

    #[tokio::test]
    async fn session_title_refuses_to_overwrite_user_named_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc = serde_json::json!({ "title": "模型想覆盖" });
        let h = harness(
            dir.path(),
            vec![
                (
                    200,
                    tool_call_body("set_title", &doc, "call-t1", &cache_usage()),
                ),
                (200, text_body("明白，不覆盖用户命名")),
            ],
            vec![crate::session_title::tool_def()],
            10_000,
            0.0,
        )
        .await;
        h.loop_.send_input(input("给会话改名")).expect("send input");

        let state = wait_until(&h.owners, |value| {
            timeline_tool_result(value).contains("用户命名")
        })
        .await;
        assert_eq!(state["title"], "handoff", "用户标题不得被覆盖: {state}");
        let source: String = h
            .owners
            .db()
            .read_blocking(|conn| {
                conn.query_row(
                    "SELECT title_source FROM sessions WHERE session_id = 'SES-HANDOFF'",
                    [],
                    |row| row.get(0),
                )
            })
            .expect("read title_source");
        assert_eq!(source, "user");
    }

    fn mid_stream_error_body(code: &str) -> String {
        let delta = serde_json::json!({"choices":[{"index":0,"delta":{"content":"半截"},"finish_reason":null}]});
        let usage = serde_json::json!({"choices":[],"usage":{"prompt_tokens":60,"completion_tokens":5,"total_tokens":65}});
        let error = serde_json::json!({"error":{"code":code,"message":"upstream exploded"}});
        format!("data: {delta}\n\ndata: {usage}\n\ndata: {error}\n\n")
    }

    fn truncated_text_error_body(prefix: &str) -> String {
        let delta = serde_json::json!({"choices":[{"index":0,"delta":{"content":prefix},"finish_reason":null}]});
        let error =
            serde_json::json!({"error":{"code":"server_error","message":"upstream exploded"}});
        format!("data: {delta}\n\ndata: {error}\n\n")
    }

    fn truncated_tool_error_body() -> String {
        let delta = serde_json::json!({"choices":[{"index":0,"delta":{"content":"我先读取配置"},"finish_reason":null}]});
        let tool = serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_x1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"conf"}}]}}]});
        let error =
            serde_json::json!({"error":{"code":"server_error","message":"upstream exploded"}});
        format!("data: {delta}\n\ndata: {tool}\n\ndata: {error}\n\n")
    }

    fn corrupt_tool_terminal_body() -> String {
        let call = serde_json::json!({"choices":[{"index":0,"delta":{"content":"我先读取配置",
            "tool_calls":[{"index":0,"id":"call_x1","type":"function",
            "function":{"name":"read_file","arguments":"{\"path\":\"conf"}}]},"finish_reason":null}]});
        let done = serde_json::json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
            "usage":cache_usage()});
        format!("data: {call}\n\ndata: {done}\n\ndata: [DONE]\n\n")
    }

    #[tokio::test]
    async fn turn_retries_retryable_mid_stream_error_and_completes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![
                (200, mid_stream_error_body("server_error")),
                (200, text_body("恢复后完成")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("瞬态失败重发"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && serde_json::to_string(&value["tail_blocks"])
                    .map_or(false, |timeline| timeline.contains("恢复后完成"))
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            2,
            "同一 turn 必须恰好两次请求:原始 + 重发"
        );
        assert!(
            state["turns"][0]["terminal"] == "completed",
            "重发成功后不得留下失败事实: {}",
            state["turns"][0]["terminal"]
        );
        let tail_blocks = serde_json::to_string(&state["tail_blocks"]).expect("tail blocks");
        assert!(
            tail_blocks.contains("半截恢复后完成"),
            "A 路续写:attempt-2 的块 = seed+续写段,一条完整块: {tail_blocks}"
        );

        assert_eq!(
            state["turns"][0]["usage"]["input_tokens"],
            serde_json::json!(60),
            "失败 attempt 的 usage 必须计入: {}",
            state["turns"][0]["usage"]
        );
        assert_eq!(
            state["turns"][0]["usage"]["output_tokens"],
            serde_json::json!(5),
            "失败 attempt 的 usage 必须计入: {}",
            state["turns"][0]["usage"]
        );
    }

    #[tokio::test]
    async fn turn_does_not_retry_non_retryable_mid_stream_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![(200, mid_stream_error_body("content_filter"))],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("内容审查不重发"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && value["turns"][0]["terminal"]["failed"]["code"] == "provider_failed"
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            1,
            "不可重试类别不得发起第二次请求"
        );
        let error = &state["turns"][0]["terminal"]["failed"];
        assert_eq!(error["code"], "provider_failed", "结算形态: {error}");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|m| m.contains("provider stream error")),
            "失败必须携带真实原因: {error}"
        );
    }

    #[tokio::test]
    async fn turn_retry_budget_exhausted_settles_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![
                (200, mid_stream_error_body("server_error")),
                (200, mid_stream_error_body("server_error")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("两次瞬态失败"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && value["turns"][0]["terminal"]["failed"]["code"] == "provider_failed"
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            2,
            "预算 1 次:原始 + 一次重发,之后必须收口"
        );
        let error = &state["turns"][0]["terminal"]["failed"];
        assert_eq!(error["code"], "provider_failed", "结算形态: {error}");
    }

    #[tokio::test]
    async fn turn_retry_injects_failed_tool_result_for_truncated_calls() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![
                (200, truncated_tool_error_body()),
                (200, text_body("收到，将重新调用")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("工具参数截断重发"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle" && timeline_tool_result(value).contains("cut off")
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            2,
            "注入失败结果后 attempt-2 完成回合"
        );
        let second = &h.requests.lock().unwrap()[1];
        assert!(second.contains("call_x1"), "失败注入必须携带原 call_id");
        assert!(
            second.contains("cut off"),
            "失败 tool_result 必须随请求回传: {second}"
        );
        assert!(
            second.contains("我先读取配置"),
            "text 前缀必须随 assistant 消息回传"
        );
        assert!(
            state["turns"][0]["terminal"] == "completed",
            "B 路完成后无失败事实: {}",
            state["turns"][0]["terminal"]
        );

        let tail_blocks = serde_json::to_string(&state["tail_blocks"]).expect("tail blocks");
        assert!(
            tail_blocks.contains("我先读取配置"),
            "B 路前缀必须作为独立块落盘: {tail_blocks}"
        );
    }

    #[tokio::test]
    async fn terminal_corrupt_tool_retries_instead_of_failing_turn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![
                (200, corrupt_tool_terminal_body()),
                (200, text_body("收到，将重新调用")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("终态坏工具重发"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle" && timeline_tool_result(value).contains("cut off")
        })
        .await;
        assert_eq!(
            h.requests.lock().unwrap().len(),
            2,
            "终态损坏工具也必须重发一次，不得直接判死"
        );
        let second = &h.requests.lock().unwrap()[1];
        assert!(
            second.contains("call_x1"),
            "失败注入必须携带原 call_id: {second}"
        );
        assert!(
            state["turns"][0]["terminal"] == "completed",
            "B 路完成后无失败事实: {}",
            state["turns"][0]["terminal"]
        );
    }

    #[tokio::test]
    async fn turn_retry_continues_from_truncated_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![
                (200, truncated_text_error_body("今天天气")),
                (200, text_body("很好，适合出门")),
            ],
            vec![],
            10_000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("文本截断续写"))
            .expect("send input");

        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && serde_json::to_string(&value["tail_blocks"]).map_or(false, |timeline| {
                    timeline.contains("今天天气很好，适合出门")
                })
        })
        .await;
        assert_eq!(h.requests.lock().unwrap().len(), 2);
        let second = &h.requests.lock().unwrap()[1];
        assert!(
            second.contains("今天天气"),
            "prefill 前缀必须随第二次请求回传: {second}"
        );
        assert!(
            state["turns"][0]["terminal"] == "completed",
            "续写完成后无失败事实: {}",
            state["turns"][0]["terminal"]
        );
        let tail_blocks = serde_json::to_string(&state["tail_blocks"]).expect("tail blocks");
        assert!(
            !tail_blocks.contains("今天天气今天天气"),
            "seed 不得重复拼接: {tail_blocks}"
        );
    }

    #[tokio::test]
    async fn tool_results_do_not_append_redundant_context_footer() {
        let dir = tempfile::tempdir().expect("tempdir");

        let h = harness(
            dir.path(),
            vec![
                (
                    200,
                    tool_call_body(
                        "handoff",
                        &serde_json::json!({ "work_summary": "只写了一句话" }),
                        "call-h3",
                        &cache_usage(),
                    ),
                ),
                (200, text_body("收到，继续")),
            ],
            vec![handoff::tool_def()],
            1000,
            0.0,
        )
        .await;
        h.loop_
            .send_input(input("交接但忘了正文"))
            .expect("send input");

        let state = wait_until(&h.owners, idle_with_turns).await;
        let requests = h.requests.lock().unwrap();
        assert!(requests.len() >= 2, "工具失败后回合必须继续推进");
        assert!(
            !requests[0].contains("[#ctx "),
            "首轮请求不得包含冗余 [#ctx] 页脚"
        );
        assert!(
            !requests[1].contains("[#ctx "),
            "第二条请求的工具结果不得再附带冗余 [#ctx] 页脚"
        );
        assert!(
            !timeline_tool_result(&state).contains("[#ctx "),
            "落库工具结果亦不得包含 [#ctx] 页脚"
        );
    }

    #[tokio::test]
    async fn widget_snapshot_is_durable_and_rebuilt_byte_identical() {
        let dir = tempfile::tempdir().expect("tempdir");
        let h = harness(
            dir.path(),
            vec![(200, text_body("one")), (200, text_body("two"))],
            vec![],
            10_000,
            0.0,
        )
        .await;
        let first = SessionTurnInput {
            text: "首轮带快照".to_string(),
            message_id: Some("in-首轮带快照".to_string()),
            widget_context: Some(serde_json::json!({
                "session_id": "SES-HANDOFF",
                "widget": {
                    "path": "/w/.qaqh/widgets/SES-HANDOFF/chart.html",
                    "title": "chart",
                },
                "model_content": {"score": 42},
            })),
            ..Default::default()
        };
        h.loop_.send_input(first).expect("send input");
        let state = wait_until(&h.owners, idle_with_turns).await;

        {
            let requests = h.requests.lock().unwrap();
            assert!(
                requests[0].contains("<widget-state>"),
                "首轮请求必须带 widget 快照"
            );
        }
        let tail_blocks = serde_json::to_string(&state["tail_blocks"]).expect("tail blocks");
        assert!(
            tail_blocks.contains("widget-state") && tail_blocks.contains("score"),
            "快照必须落库为 durable Input: {tail_blocks}"
        );

        h.loop_
            .send_input(input("次轮不带快照"))
            .expect("send input");
        wait_until(&h.owners, |v| {
            v["activity"] == "idle" && v["turns"].as_array().is_some_and(|t| t.len() >= 2)
        })
        .await;
        let requests = h.requests.lock().unwrap();
        assert!(
            requests[1].contains("<widget-state>") && requests[1].contains("score"),
            "次轮重建必须逐字节带上落库的快照（消息即历史）: {}",
            &requests[1][..requests[1].len().min(600)]
        );
    }

    #[tokio::test]
    async fn context_overflow_error_lowers_the_denominator() {
        let dir = tempfile::tempdir().expect("tempdir");
        let overflow = serde_json::json!({"error":{"message":
            "This model's maximum context length is 1200 tokens. However, your request is too long.",
            "type":"invalid_request_error","code":"context_length_exceeded"}})
        .to_string();
        let h = harness(
            dir.path(),
            vec![(400, overflow)],
            vec![handoff::tool_def()],
            2000,
            0.5,
        )
        .await;
        h.loop_.send_input(input("推超限")).expect("send input");

        let state = wait_until(&h.owners, idle_with_turns).await;
        assert_eq!(
            state["turns"][0]["terminal"]["failed"]["code"], "context_overflow",
            "超限不得伪装成一般 provider 失败"
        );
        assert_eq!(
            handoff::effective_window(&h.base_url, "test-model", 2000),
            1000,
            "无实测记录时按声明值一半保守收敛"
        );
    }

    #[tokio::test]
    async fn hard_pressure_folds_tool_results_and_leaves_visible_inputs() {
        let dir = tempfile::tempdir().expect("tempdir");

        let usage_80 = serde_json::json!({"prompt_tokens":60,"completion_tokens":5,"total_tokens":65,
            "prompt_cache_hit_tokens":740,"prompt_cache_miss_tokens":60});
        let bad = tool_call_body(
            "handoff",
            &serde_json::json!({ "handoff_doc": "  ", "work_summary": "空正文" }),
            "call-h3",
            &usage_80,
        );
        let h = harness(
            dir.path(),
            vec![(200, bad), (200, text_body("收到，这就写文档"))],
            vec![handoff::tool_def()],
            1000,
            0.75,
        )
        .await;
        h.loop_.send_input(input("压力大")).expect("send input");

        let state = wait_until(&h.owners, idle_with_turns).await;
        let requests = h.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].contains("context_fold_threshold: 75%"),
            "系统提示 [Environment] 必须宣告本会话压缩阈值"
        );
        assert!(
            !requests[1].contains(FOLD_NOTE),
            "同轮压线不得再用工具结果折叠冒充压缩"
        );
        assert!(
            !requests[1].contains("[SYSTEM · HANDOFF REQUIRED]"),
            "同轮压线不得改道成强制 handoff"
        );
        assert!(
            requests[1].contains("不能为空"),
            "未落水位前，工具结果必须仍在模型上下文里"
        );
        let watchdog = state["tail_blocks"]
            .as_array()
            .expect("tail blocks")
            .iter()
            .filter(|entry| {
                entry["kind"] == "User"
                    && entry["purpose"] == "Interject"
                    && entry["actor"] == "Api"
            })
            .count();
        assert_eq!(watchdog, 0, "压缩水位不在同轮注入交接指令");
    }

    #[tokio::test]
    async fn threshold_compacts_prior_turns_into_a_durable_watermark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let usage_80 = serde_json::json!({"prompt_tokens":60,"completion_tokens":5,"total_tokens":65,
            "prompt_cache_hit_tokens":740,"prompt_cache_miss_tokens":60});
        let h = harness(
            dir.path(),
            vec![
                (200, text_with_usage("首轮完成", &usage_80)),
                (200, text_body("先前工作已收束，待办是新任务")),
                (200, text_body("次轮完成")),
            ],
            Vec::new(),
            1000,
            0.75,
        )
        .await;

        h.loop_
            .send_input(input("旧任务细节-MARKER"))
            .expect("turn 1");
        wait_until(&h.owners, idle_with_turns).await;

        h.loop_.send_input(input("新任务")).expect("turn 2");
        let state = wait_until(&h.owners, |value| {
            value["activity"] == "idle"
                && value["turns"]
                    .as_array()
                    .is_some_and(|turns| turns.len() >= 2)
        })
        .await;

        let summary = state["pinned_compaction"]["summary"]
            .as_str()
            .filter(|summary| !summary.trim().is_empty())
            .expect("超阈值必须把压缩摘要钉进快照，而不是只在内存里折叠工具结果");
        let requests = h.requests.lock().unwrap().clone();
        let compact_req = requests
            .iter()
            .find(|request| request.contains("[Compacted prior context summary]"))
            .expect("压缩后的模型请求必须带上持久摘要");
        assert!(
            compact_req.contains(summary),
            "请求里的摘要必须与落库摘要一致"
        );
        assert!(
            !compact_req.contains("旧任务细节-MARKER"),
            "水位之前的原文不得再进模型上下文"
        );
        assert!(compact_req.contains("新任务"));

        let active = h
            .owners
            .get_or_create("SES-HANDOFF")
            .load_active_context()
            .await
            .expect("active context");
        let (_, entry) = active.compaction.expect("durable compaction watermark");
        assert!(entry.covers_through_seq > 0);
        assert!(entry.blocks_compacted >= 1);
        let surviving = active
            .messages
            .iter()
            .map(|message| message.text_content())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !surviving.contains("旧任务细节-MARKER"),
            "水位必须从活跃上下文丢掉被覆盖的消息: {surviving}"
        );
        assert!(surviving.contains("新任务"));
    }

    #[tokio::test]
    async fn turn_two_preserves_pure_tool_call_round_and_system_prefix_byte_identically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let usage_low = serde_json::json!({"prompt_tokens":100,"completion_tokens":5,"total_tokens":105,
            "prompt_cache_hit_tokens":80,"prompt_cache_miss_tokens":20});
        let pure_tool = tool_call_body(
            "handoff",
            &serde_json::json!({ "handoff_doc": "  ", "work_summary": "纯工具轮" }),
            "call-pure-1",
            &usage_low,
        );
        let h = harness(
            dir.path(),
            vec![
                (200, pure_tool),
                (200, text_body("turn 1 done")),
                (200, text_body("turn 2 done")),
            ],
            vec![handoff::tool_def()],
            10_000,
            0.75,
        )
        .await;
        h.loop_.send_input(input("第一回合")).expect("send turn 1");
        wait_until(&h.owners, idle_with_turns).await;

        h.loop_.send_input(input("第二回合")).expect("send turn 2");
        wait_until(&h.owners, |v| {
            v["activity"] == "idle" && v["turns"].as_array().is_some_and(|t| t.len() >= 2)
        })
        .await;

        let requests = h.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3, "首回合两轮 + 次回合一轮");
        let req_t1_r2: serde_json::Value = serde_json::from_str(&requests[1]).expect("t1 r2 json");
        let req_t2_r1: serde_json::Value = serde_json::from_str(&requests[2]).expect("t2 r1 json");
        let t1_msgs = req_t1_r2["messages"].as_array().expect("t1 messages");
        let t2_msgs = req_t2_r1["messages"].as_array().expect("t2 messages");
        assert!(
            t2_msgs.len() > t1_msgs.len(),
            "次回合应包含首回合全部前缀 + 首回合终答 + 次回合用户输入"
        );
        assert_eq!(
            &t2_msgs[..t1_msgs.len()],
            t1_msgs.as_slice(),
            "次回合前缀必须与首回合末轮逐字节一致（不得丢纯工具轮或改写 system 环境块）"
        );
        let system_text = t2_msgs[0]["content"].as_str().unwrap_or_default();
        assert!(system_text.contains("context_fold_threshold: 75%"));
    }

    #[tokio::test]
    async fn responses_opaque_items_stay_byte_identical_across_turns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let r1_tool = concat!(
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"rs_1\",\"type\":\"reasoning\",\"status\":\"completed\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"plan\"}],\"encrypted_content\":\"enc_abc\"}}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"status\":\"completed\",\"call_id\":\"call_r1\",\"name\":\"handoff\",\"arguments\":\"{\\\"handoff_doc\\\":\\\"  \\\",\\\"work_summary\\\":\\\"x\\\"}\"}}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"test-model\",\"output\":[{\"id\":\"rs_1\",\"type\":\"reasoning\",\"status\":\"completed\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"plan\"}],\"encrypted_content\":\"enc_abc\"},{\"id\":\"fc_1\",\"type\":\"function_call\",\"status\":\"completed\",\"call_id\":\"call_r1\",\"name\":\"handoff\",\"arguments\":\"{\\\"handoff_doc\\\":\\\"  \\\",\\\"work_summary\\\":\\\"x\\\"}\"}],\"usage\":{\"input_tokens\":100,\"output_tokens\":10,\"total_tokens\":110}}}\n\n",
            "data: [DONE]\n\n"
        )
        .to_string();
        let r_text = |id: &str, msg_id: &str, text: &str| {
            format!(
                "event: response.output_text.delta\n\
                 data: {{\"type\":\"response.output_text.delta\",\"item_id\":\"{msg_id}\",\"output_index\":0,\"content_index\":0,\"delta\":\"{text}\"}}\n\n\
                 event: response.output_item.done\n\
                 data: {{\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{{\"id\":\"{msg_id}\",\"type\":\"message\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"{text}\",\"annotations\":[]}}]}}}}\n\n\
                 event: response.completed\n\
                 data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"{id}\",\"status\":\"completed\",\"model\":\"test-model\",\"usage\":{{\"input_tokens\":120,\"output_tokens\":5,\"total_tokens\":125}}}}}}\n\n\
                 data: [DONE]\n\n"
            )
        };
        let script = vec![
            (200u16, r1_tool),
            (200, r_text("resp_2", "msg_1", "turn 1 done")),
            (200, r_text("resp_3", "msg_2", "turn 2 done")),
        ];
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-HANDOFF".into(),
                parent_session_id: None,
                title: "responses-cache".into(),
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
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-HANDOFF",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", server.server_addr());
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let script = Arc::new(Mutex::new(script));
            let cursor = Arc::new(Mutex::new(0usize));
            let requests = Arc::clone(&requests);
            std::thread::spawn(move || {
                let header =
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                        .expect("header");
                for mut request in server.incoming_requests() {
                    let mut body = String::new();
                    let _ = request.as_reader().read_to_string(&mut body);
                    requests.lock().unwrap().push(body);
                    let (status, payload) = {
                        let script = script.lock().unwrap();
                        let mut cursor = cursor.lock().unwrap();
                        let index = (*cursor).min(script.len() - 1);
                        *cursor += 1;
                        script[index].clone()
                    };
                    let _ = request.respond(
                        tiny_http::Response::from_string(payload)
                            .with_status_code(status)
                            .with_header(header.clone()),
                    );
                }
            });
        }
        let provider =
            qaqh_llm::ProviderConfig::responses(&base_url, "sk-test", "test-model", None);
        let spec = ProviderRequestSpec::new(provider, 1024)
            .with_context(10_000, 0.75)
            .with_tools(vec![handoff::tool_def()]);
        let loop_ = SessionLoop::new("SES-HANDOFF", owner, port, spec, dir.path().to_path_buf());

        loop_.send_input(input("第一回合")).expect("send turn 1");
        wait_until(&owners, idle_with_turns).await;
        loop_.send_input(input("第二回合")).expect("send turn 2");
        wait_until(&owners, |v| {
            v["activity"] == "idle" && v["turns"].as_array().is_some_and(|t| t.len() >= 2)
        })
        .await;

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[1].contains("enc_abc"),
            "首回合次轮必须已携带原生 ResponseOutputItem（不得等到次回合才冒出）: {}",
            requests[1]
        );
        let req_t1_r2: serde_json::Value = serde_json::from_str(&requests[1]).expect("t1 r2 json");
        let req_t2_r1: serde_json::Value = serde_json::from_str(&requests[2]).expect("t2 r1 json");
        assert_eq!(
            req_t1_r2["prompt_cache_key"], "SES-HANDOFF",
            "Responses 线生产路径必须自动绑定会话级 prompt_cache_key"
        );
        assert_eq!(
            req_t2_r1["prompt_cache_key"], "SES-HANDOFF",
            "次回合 prompt_cache_key 必须与首回合一致"
        );
        assert_eq!(
            req_t2_r1["instructions"], req_t1_r2["instructions"],
            "首回合与次回合 instructions 必须逐字节一致"
        );
        let t1_input = req_t1_r2["input"].as_array().expect("t1 input");
        let t2_input = req_t2_r1["input"].as_array().expect("t2 input");
        assert!(t2_input.len() > t1_input.len());

        for (index, (t1_item, t2_item)) in t1_input.iter().zip(t2_input.iter()).enumerate() {
            assert_eq!(
                t2_item, t1_item,
                "次回合 input 前缀第 {index} 项必须与首回合末轮逐字节一致"
            );
        }
    }

    #[tokio::test]
    async fn qwen4_max_anthropic_signature_survives_across_turns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sse_turn1 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_q1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"qwen4-max\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"摘要：先算乘法\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_qwen4_enc_v1\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"391\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":12}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        )
        .to_string();
        let sse_turn2 = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_q2\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"qwen4-max\",\"content\":[],\"stop_reason\":null,\"usage\":{\"input_tokens\":80,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"收到\"}}\n\n",
            "event: content_block_stop\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":4}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        )
        .to_string();
        let script = vec![(200u16, sse_turn1), (200u16, sse_turn2)];
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-HANDOFF".into(),
                parent_session_id: None,
                title: "qwen4".into(),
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
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-HANDOFF",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", server.server_addr());
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let script = Arc::new(Mutex::new(script));
            let cursor = Arc::new(Mutex::new(0usize));
            let requests = Arc::clone(&requests);
            std::thread::spawn(move || {
                let header =
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                        .expect("header");
                for mut request in server.incoming_requests() {
                    let mut body = String::new();
                    let _ = request.as_reader().read_to_string(&mut body);
                    requests.lock().unwrap().push(body);
                    let (status, payload) = {
                        let script = script.lock().unwrap();
                        let mut cursor = cursor.lock().unwrap();
                        let index = (*cursor).min(script.len() - 1);
                        *cursor += 1;
                        script[index].clone()
                    };
                    let _ = request.respond(
                        tiny_http::Response::from_string(payload)
                            .with_status_code(status)
                            .with_header(header.clone()),
                    );
                }
            });
        }
        let mut provider =
            qaqh_llm::ProviderConfig::messages(&base_url, "sk-qwen", "qwen4-max", None);
        provider.qwen4_max_thinking_optimization = true;
        let spec = ProviderRequestSpec::new(provider, 4096)
            .with_effort("low")
            .with_context(32_000, 0.75);
        let loop_ = SessionLoop::new("SES-HANDOFF", owner, port, spec, dir.path().to_path_buf());

        loop_
            .send_input(input("请计算 17*23"))
            .expect("send turn 1");
        wait_until(&owners, idle_with_turns).await;
        loop_.send_input(input("继续验证")).expect("send turn 2");
        wait_until(&owners, |v| {
            v["activity"] == "idle" && v["turns"].as_array().is_some_and(|t| t.len() >= 2)
        })
        .await;

        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        let req1: serde_json::Value = serde_json::from_str(&requests[0]).expect("req1 json");
        let req2: serde_json::Value = serde_json::from_str(&requests[1]).expect("req2 json");
        assert_eq!(req1["thinking"]["display"], "summarized");
        assert_eq!(req2["thinking"]["display"], "summarized");
        let replayed = &req2["messages"][1]["content"][0];
        assert_eq!(replayed["type"], "thinking");
        assert_eq!(replayed["thinking"], "摘要：先算乘法");
        assert_eq!(
            replayed["signature"], "sig_qwen4_enc_v1",
            "跨回合历史 assistant 思考密文 signature 必须原样回传: {req2}"
        );
    }

    use qaqh_protocol::ContentRef as V3ContentRef;
    use qaqh_protocol::{BlockKind, SessionEvent, SessionEventFrame};

    const ANSWER_CHUNKS: [&str; 3] = ["好的，", "我这就开始", "展开调查"];

    fn normal_order_answer_then_tool_sse() -> String {
        let mut frames = Vec::new();
        for text in ANSWER_CHUNKS {
            frames.push(
                serde_json::json!({
                    "choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]
                })
                .to_string(),
            );
        }
        frames.push(
            serde_json::json!({
                "choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{
                    "index":0,"id":"call_order_1","type":"function",
                    "function":{"name":"__probe_unknown__","arguments":"{\"path\":\"x\"}"}
                }]},"finish_reason":null}]
            })
            .to_string(),
        );
        frames.push(
            serde_json::json!({
                "choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}
            })
            .to_string(),
        );
        let mut body = String::new();
        for frame in frames {
            body.push_str("data: ");
            body.push_str(&frame);
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        body
    }

    fn stop_sse() -> String {
        concat!(
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
            "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string()
    }

    struct OutboundProbe {
        loop_: Arc<SessionLoop>,
        rx: tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
        upstream_written_at: Arc<Mutex<Option<std::time::Instant>>>,
        _owners: Arc<OwnerDirectory>,
    }

    async fn outbound_probe(dir: &std::path::Path) -> OutboundProbe {
        let owners = Arc::new(OwnerDirectory::open(dir.join("qaqh.db")).expect("open owners db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-OUTBOUND".into(),
                parent_session_id: None,
                title: "outbound".into(),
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
        let rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-OUTBOUND",
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let base_url = format!("http://{}", server.server_addr());
        let upstream_written_at: Arc<Mutex<Option<std::time::Instant>>> =
            Arc::new(Mutex::new(None));
        {
            let t0 = Arc::clone(&upstream_written_at);
            std::thread::spawn(move || {
                let header =
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                        .expect("header");
                let mut n = 0usize;
                for request in server.incoming_requests() {
                    let payload = if n == 0 {
                        normal_order_answer_then_tool_sse()
                    } else {
                        stop_sse()
                    };
                    n += 1;

                    if n == 1 {
                        *t0.lock().unwrap() = Some(std::time::Instant::now());
                    }
                    let _ = request.respond(
                        tiny_http::Response::from_string(payload).with_header(header.clone()),
                    );
                }
            });
        }
        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new("SES-OUTBOUND", owner, port, spec, dir.to_path_buf());
        OutboundProbe {
            loop_,
            rx,
            upstream_written_at,
            _owners: owners,
        }
    }

    fn brief(event: &SessionEvent) -> String {
        let debug = format!("{event:?}");
        debug.chars().take(150).collect()
    }

    #[tokio::test]
    async fn upstream_chunk_to_outbound_latency_and_stream_completeness() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut probe = outbound_probe(dir.path()).await;
        probe
            .loop_
            .send_input(input("开始调查"))
            .expect("send input");

        let mut frames: Vec<(Arc<SessionEventFrame>, std::time::Instant)> = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(8), probe.rx.recv()).await {
                Ok(Ok(frame)) => {
                    let ended = matches!(frame.event, SessionEvent::TurnFinished { .. });
                    frames.push((frame, std::time::Instant::now()));
                    if ended {
                        break;
                    }
                }
                Ok(Err(error)) => panic!("event channel: {error}"),
                Err(_) => panic!("出站帧未在 8s 内收齐（已收 {} 帧）", frames.len()),
            }
        }

        let t0 = probe
            .upstream_written_at
            .lock()
            .unwrap()
            .expect("上游未写出 SSE");
        eprintln!(
            "=== 出站口观测：t0 = 上游首个 SSE respond（共 {} 帧）===",
            frames.len()
        );
        for (frame, at) in &frames {
            eprintln!(
                "seq={:<3} +{:<5}ms {}",
                frame.meta.seq,
                at.saturating_duration_since(t0).as_millis(),
                brief(&frame.event)
            );
        }

        let first = frames
            .iter()
            .find(|(f, _)| {
                matches!(
                    f.event,
                    SessionEvent::AnswerDelta { .. } | SessionEvent::ToolArgumentsDelta { .. }
                )
            })
            .expect("上游内容没有驱动任何出站帧");
        let first_ms = first.1.saturating_duration_since(t0).as_millis();
        let last_ms = frames
            .last()
            .unwrap()
            .1
            .saturating_duration_since(t0)
            .as_millis();
        eprintln!("[延迟] 首帧 {first_ms}ms / 回合收口 {last_ms}ms（下界，不含 axum+网络）");
        assert!(
            first_ms < 5_000,
            "上游内容到出站口首帧超过 5s：{first_ms}ms"
        );
        assert!(last_ms < 8_000, "回合收口超过 8s：{last_ms}ms");

        eprintln!(
            "[上游] content 分片顺序 = {ANSWER_CHUNKS:?}（全部在 tool_calls 之前，时间顺序正常）"
        );
        let expected: String = ANSWER_CHUNKS.concat();
        let seal_text = frames.iter().find_map(|(f, _)| match &f.event {
            SessionEvent::TimelineAppended { block, .. } if block.kind == BlockKind::Answer => {
                match &block.content {
                    V3ContentRef::Inline { text } => Some(text.as_str()),
                    _ => None,
                }
            }
            _ => None,
        });
        assert_eq!(
            seal_text,
            Some(expected.as_str()),
            "上游全文在 seal 里必须完整；若这里就缺，是上游/解析丢信息，不是展示通道问题"
        );

        let answer_deltas: Vec<(u64, &str)> = frames
            .iter()
            .filter_map(|(f, _)| match &f.event {
                SessionEvent::AnswerDelta { text, .. } => Some((f.meta.seq, text.as_str())),
                _ => None,
            })
            .collect();
        let tool_declared_seq = frames.iter().find_map(|(f, _)| match &f.event {
            SessionEvent::ToolCallUpdated { .. } => Some(f.meta.seq),
            _ => None,
        });
        eprintln!("[完整度] answer AnswerDelta 序列 = {answer_deltas:?}");
        eprintln!(
            "[完整度] seal 全文 = {seal_text:?} / 首个 ToolCallUpdated seq = {tool_declared_seq:?}"
        );

        let assembled_answer: String = answer_deltas.iter().map(|(_, t)| *t).collect();
        assert_eq!(
            assembled_answer, expected,
            "AnswerDelta 拼接终值不等于完整回答（丢尾或累计重复）"
        );
        if let Some(seq) = tool_declared_seq {
            let before_tool: String = answer_deltas
                .iter()
                .filter(|(s, _)| *s < seq)
                .map(|(_, t)| *t)
                .collect();
            assert_eq!(
                before_tool, expected,
                "完整回答的所有增量帧必须先于工具声明（seq {seq}）到达出站口"
            );
        }

        let first_answer_seq = answer_deltas.first().map(|(s, _)| *s);
        let last_answer_seq = answer_deltas.last().map(|(s, _)| *s);
        let interleaved: Vec<u64> = frames
            .iter()
            .filter_map(|(f, _)| {
                let is_tool_frame = matches!(
                    f.event,
                    SessionEvent::ToolArgumentsDelta { .. } | SessionEvent::ToolCallUpdated { .. }
                );
                let within =
                    Some(f.meta.seq) > first_answer_seq && Some(f.meta.seq) < last_answer_seq;
                (is_tool_frame && within).then_some(f.meta.seq)
            })
            .collect();
        eprintln!(
            "[顺序] answer 区间 {first_answer_seq:?}..={last_answer_seq:?} 内夹的工具帧 seq = {interleaved:?}"
        );
        assert!(
            interleaved.is_empty(),
            "工具展示帧插在 answer 的两帧 AnswerDelta 之间 → 前端呈现『半句 → 工具卡片 → 事后补全』"
        );
    }

    #[tokio::test]
    async fn successor_hook_fires_once_per_sealed_handoff() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc = "交接文档正文";
        let body = tool_call_body(
            handoff::TOOL_NAME,
            &serde_json::json!({"handoff_doc": doc, "work_summary": "后继摘要"}),
            "call-handoff-hook",
            &cache_usage(),
        );
        let _env_guard = QAQH_DATA_DIR_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = std::env::var_os("QAQH_DATA_DIR");
        unsafe { std::env::set_var("QAQH_DATA_DIR", dir.path().join("root")) };

        let h = harness(
            dir.path(),
            vec![(200, body)],
            vec![handoff::tool_def()],
            10_000,
            0.5,
        )
        .await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        h.loop_.set_successor_hook(Arc::new(move |metadata| {
            sink.lock().unwrap().push(metadata);
        }));

        h.loop_
            .send_input(SessionTurnInput {
                text: "触发交接".to_string(),
                message_id: Some("in-handoff-hook".to_string()),
                ..Default::default()
            })
            .expect("send input");

        let _ = wait_until(&h.owners, idle_with_turns).await;

        let recorded = seen.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            1,
            "封箱必须且只能触发一次后继钩子: {recorded:?}"
        );
        assert_eq!(recorded[0].session_id, "SES-HANDOFF");
        assert!(
            recorded[0].doc_path.ends_with(".md"),
            "{:?}",
            recorded[0].doc_path
        );
        assert!(
            recorded[0].files.is_empty(),
            "临时目录非 git 仓，文件清单应为空: {:?}",
            recorded[0].files
        );

        match previous {
            Some(value) => unsafe { std::env::set_var("QAQH_DATA_DIR", value) },
            None => unsafe { std::env::remove_var("QAQH_DATA_DIR") },
        }
    }
}

#[tokio::test]
async fn effective_workspace_follows_resolver_at_turn_boundary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ws = dir.path().join("ws");
    let owners =
        Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open owners db"));
    let owner = owners.get_or_create("SES-WSWAP");
    let port = Arc::new(WorkspaceToolPort::new(
        "SES-WSWAP",
        crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        )),
        ToolPolicySnapshot::workspace_write(ws.clone()),
        owner.lifecycle(),
        Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
    ));
    let spec = ProviderRequestSpec::new(
        qaqh_llm::ProviderConfig::responses("https://example.com", "", "m", None),
        1024,
    );
    let loop_ = SessionLoop::new("SES-WSWAP", owner, port.clone(), spec, ws.clone());

    assert_eq!(loop_.effective_workspace(), ws);
    assert_eq!(port.workspace_root(), ws);

    let wt = ws.join(".qaqh").join("worktree").join("feature-wt");
    std::fs::create_dir_all(&wt).expect("create worktree dir");
    let resolved = wt.clone();
    loop_.set_workspace_resolver(Arc::new(move |_| Some(resolved.clone())));
    assert_eq!(loop_.effective_workspace(), wt);
    assert_eq!(port.workspace_root(), wt, "端口快照必须跟随新根");
    assert!(
        port.sandbox_spec().writable_roots.contains(&wt),
        "沙箱 writable roots 必须跟随新根（否则 exec 锚定旧根）"
    );

    assert_eq!(loop_.effective_workspace(), wt);
    loop_.set_workspace_resolver(Arc::new(|_| None));
    assert_eq!(loop_.effective_workspace(), wt);
    assert_eq!(port.workspace_root(), wt);
}

#[cfg(test)]
mod disk_full_fail_closed_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::session_input::SessionTurnInput;
    use qaqh_protocol::{ActivityState, TurnTerminal};
    use qaqh_protocol::{BlockKind, SessionEvent};
    use qaqh_session::db as db_store;
    use qaqh_session::owner::OwnerDirectory;

    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::SessionLoop;
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn sse_server() -> (tiny_http::Server, String) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let addr = format!("http://{}", server.server_addr());
        (server, addr)
    }

    fn spawn_gated_sse_response(
        server: tiny_http::Server,
        body: String,
        release: Arc<std::sync::atomic::AtomicBool>,
    ) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            for request in server.incoming_requests() {
                while !release.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let _ = request.respond(
                    tiny_http::Response::from_string(body.clone()).with_header(header.clone()),
                );
            }
        });
    }

    #[tokio::test]
    async fn disk_full_seal_fails_closed_instead_of_lying_completed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-DISKFULL".into(),
                parent_session_id: None,
                title: "diskfull".into(),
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
        let mut rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-DISKFULL",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));

        let big_answer = "x".repeat(2 * 1024 * 1024);
        let sse_body = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{big_answer}\"}},\"finish_reason\":null}}]}}\n\n\
             data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}}}\n\n\
             data: [DONE]\n\n"
        );
        let (server, base_url) = sse_server();
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        spawn_gated_sse_response(server, sse_body, Arc::clone(&release));

        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new("SES-DISKFULL", owner, port, spec, dir.path().to_path_buf());

        loop_
            .send_input(SessionTurnInput {
                text: "写一篇长文".to_string(),
                message_id: Some("IN-DISK".to_string()),
                ..Default::default()
            })
            .expect("send input");
        for _ in 0..200 {
            if loop_.active_turn().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loop_.active_turn().is_some(), "回合必须已启动");

        owners
            .db()
            .write_blocking(|conn| {
                let pages: i64 = conn
                    .query_row("PRAGMA page_count", [], |row| row.get(0))
                    .map_err(qaqh_session::db::DbError::from)?;
                conn.execute_batch(&format!("PRAGMA max_page_count = {}", pages + 4))
                    .map_err(qaqh_session::db::DbError::from)?;
                Ok::<(), qaqh_session::db::DbError>(())
            })
            .expect("squeeze max_page_count");
        release.store(true, std::sync::atomic::Ordering::SeqCst);

        let terminal = loop {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Ok(frame)) => match (*frame).event.clone() {
                    SessionEvent::TimelineAppended { block, .. } => {
                        assert!(
                            !matches!(block.kind, BlockKind::Answer | BlockKind::Reasoning),
                            "盘满时答案块 seal 失败,不得广播 assistant 块(旧实现假成功,必红)"
                        );
                    }
                    SessionEvent::TurnFinished { terminal, .. } => break terminal,
                    _ => {}
                },
                Ok(Err(error)) => panic!("event channel: {error}"),
                Err(_) => panic!("盘满回合必须在时限内收到终态事件"),
            }
        };
        let TurnTerminal::Failed {
            code: turn_error_code,
            message: turn_error_message,
        } = &terminal
        else {
            panic!("expected failed terminal, got {terminal:?}");
        };
        assert_eq!(turn_error_code, "response_persist_failed");
        assert!(
            turn_error_message.contains("磁盘空间不足，上下文未保存"),
            "盘满错误文本必须明确提示上下文未保存: {turn_error_message}"
        );

        owners
            .db()
            .read_blocking(|conn| {
                let assistant: Option<String> = conn
                    .query_row(
                        "SELECT kind FROM blocks WHERE session_id = 'SES-DISKFULL' \
                         AND kind IN ('answer', 'reasoning')",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(qaqh_session::db::DbError::from)
                    .unwrap_or(None);
                assert!(
                    assistant.is_none(),
                    "盘满时答案块不得落盘(seal 失败必须如实判死,不是假成功)"
                );
                let (stored_terminal, error_code, error_message): (
                    Option<String>,
                    Option<String>,
                    Option<String>,
                ) = conn
                    .query_row(
                        "SELECT terminal, error_code, error_message FROM turns \
                         WHERE session_id = 'SES-DISKFULL' LIMIT 1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(qaqh_session::db::DbError::from)?;
                assert_eq!(
                    stored_terminal.as_deref(),
                    Some("failed"),
                    "turn 终态必须按 failed 收口: {stored_terminal:?}"
                );
                assert!(
                    error_code.as_deref() == Some("response_persist_failed")
                        && error_message
                            .as_deref()
                            .is_some_and(|message| message.contains("磁盘空间不足")),
                    "turn 终态必须携带持久化失败码与盘满提示: {error_code:?} / {error_message:?}"
                );
                Ok::<(), qaqh_session::db::DbError>(())
            })
            .expect("verify db state");
    }

    #[tokio::test]
    async fn finish_turn_persist_failure_unlocks_ui_and_notifies_terminal_once() {
        use crate::session_loop::TurnTerminalNotice;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-FINISH-FAIL".into(),
                parent_session_id: None,
                title: "finish-fail".into(),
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
        let mut rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-FINISH-FAIL",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));

        let big_answer = "x".repeat(2 * 1024 * 1024);
        let sse_body = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{big_answer}\"}},\"finish_reason\":null}}]}}\n\n\
             data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}}}\n\n\
             data: [DONE]\n\n"
        );
        let (server, base_url) = sse_server();
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        spawn_gated_sse_response(server, sse_body, Arc::clone(&release));

        let mut provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new(
            "SES-FINISH-FAIL",
            owner,
            port,
            spec,
            dir.path().to_path_buf(),
        );

        let notice_count = Arc::new(AtomicUsize::new(0));
        let notices: Arc<Mutex<Vec<TurnTerminalNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let count_hook = Arc::clone(&notice_count);
        let notices_hook = Arc::clone(&notices);
        loop_.set_terminal_port(Arc::new(move |notice| {
            count_hook.fetch_add(1, Ordering::SeqCst);
            notices_hook.lock().expect("lock").push(notice);
        }));

        loop_
            .send_input(SessionTurnInput {
                text: "触发双失败".to_string(),
                message_id: Some("IN-FINISH-FAIL".to_string()),
                ..Default::default()
            })
            .expect("send input");
        for _ in 0..200 {
            if loop_.active_turn().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loop_.active_turn().is_some(), "回合必须已启动");

        owners
            .db()
            .write_blocking(|conn| {
                let pages: i64 = conn
                    .query_row("PRAGMA page_count", [], |row| row.get(0))
                    .map_err(qaqh_session::db::DbError::from)?;
                conn.execute_batch(&format!(
                    "PRAGMA max_page_count = {};\
                     CREATE TRIGGER block_turn_update BEFORE UPDATE ON turns \
                     BEGIN SELECT RAISE(ABORT, 'simulated finish_turn failure'); END;",
                    pages + 4
                ))
                .map_err(qaqh_session::db::DbError::from)?;
                Ok::<(), qaqh_session::db::DbError>(())
            })
            .expect("inject dual failure");
        release.store(true, Ordering::SeqCst);

        let mut terminal_outcome = None;
        let mut got_idle = false;
        while terminal_outcome.is_none() || !got_idle {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Ok(frame)) => match (*frame).event.clone() {
                    SessionEvent::TurnFinished { terminal, .. } => {
                        terminal_outcome = Some(terminal);
                    }
                    SessionEvent::ActivityChanged {
                        activity: ActivityState::Idle,
                        ..
                    } => {
                        got_idle = true;
                    }
                    _ => {}
                },
                Ok(Err(error)) => panic!("event channel: {error}"),
                Err(_) => panic!(
                    "finish_turn 失败后前端必须收到 TurnFinished(Failed) 与 ActivityChanged(Idle)(旧实现永久挂死)"
                ),
            }
        }

        let terminal = terminal_outcome.expect("terminal outcome");
        let TurnTerminal::Failed {
            code: turn_error_code,
            message: turn_error_message,
        } = &terminal
        else {
            panic!("expected failed terminal, got {terminal:?}");
        };
        assert_eq!(turn_error_code, "response_persist_failed");
        assert!(
            turn_error_message.contains("磁盘空间不足，上下文未保存"),
            "必须保留盘满上下文未保存提示: {turn_error_message}"
        );
        assert!(
            turn_error_message.contains("simulated finish_turn failure"),
            "必须合并 finish_turn 落库失败原因: {turn_error_message}"
        );

        for _ in 0..200 {
            if loop_.active_turn().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loop_.active_turn().is_none(), "active turn must clear");
        assert_eq!(
            notice_count.load(Ordering::SeqCst),
            1,
            "terminal_port 必须精确触发 1 次(旧实现会触发 2 次)"
        );
        let notices = notices.lock().expect("lock");
        assert!(matches!(notices[0].terminal, TurnTerminal::Failed { .. }));
    }

    #[tokio::test]
    async fn finish_completed_persist_failure_emits_failed_and_idle() {
        use crate::session_loop::TurnTerminalNotice;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        let owners = Arc::new(OwnerDirectory::open(dir.path().join("qaqh.db")).expect("open"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-COMP-FAIL".into(),
                parent_session_id: None,
                title: "comp-fail".into(),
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
        let mut rx = owner.subscribe_v3();
        let manager = crate::tool_registration::build_tool_manager(Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-COMP-FAIL",
            manager,
            ToolPolicySnapshot::workspace_write(dir.path().join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));

        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"short answer\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
            "data: [DONE]\n\n",
        ).to_string();
        let (server, base_url) = sse_server();
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        spawn_gated_sse_response(server, sse_body, Arc::clone(&release));

        let provider = qaqh_llm::ProviderConfig::chat(
            &base_url,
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
        let loop_ = SessionLoop::new("SES-COMP-FAIL", owner, port, spec, dir.path().to_path_buf());

        let notice_count = Arc::new(AtomicUsize::new(0));
        let notices: Arc<Mutex<Vec<TurnTerminalNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let count_hook = Arc::clone(&notice_count);
        let notices_hook = Arc::clone(&notices);
        loop_.set_terminal_port(Arc::new(move |notice| {
            count_hook.fetch_add(1, Ordering::SeqCst);
            notices_hook.lock().expect("lock").push(notice);
        }));

        loop_
            .send_input(SessionTurnInput {
                text: "触发 finish_completed 落库失败".to_string(),
                message_id: Some("IN-COMP-FAIL".to_string()),
                ..Default::default()
            })
            .expect("send input");
        for _ in 0..200 {
            if loop_.active_turn().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loop_.active_turn().is_some(), "回合必须已启动");

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_turn_update BEFORE UPDATE ON turns \
                     BEGIN SELECT RAISE(ABORT, 'turns update failed'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject trigger");
        release.store(true, Ordering::SeqCst);

        let mut terminal_outcome = None;
        let mut got_idle = false;
        while terminal_outcome.is_none() || !got_idle {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Ok(frame)) => match (*frame).event.clone() {
                    SessionEvent::TurnFinished { terminal, .. } => {
                        terminal_outcome = Some(terminal);
                    }
                    SessionEvent::ActivityChanged {
                        activity: ActivityState::Idle,
                        ..
                    } => {
                        got_idle = true;
                    }
                    _ => {}
                },
                Ok(Err(error)) => panic!("event channel: {error}"),
                Err(_) => {
                    panic!("finish_completed 失败后前端必须收到 TurnFinished(Failed) 与 Idle")
                }
            }
        }

        let TurnTerminal::Failed {
            code: turn_error_code,
            message: turn_error_message,
        } = terminal_outcome.expect("terminal outcome")
        else {
            panic!("expected TurnTerminal::Failed");
        };
        assert_eq!(turn_error_code, "response_persist_failed");
        assert!(turn_error_message.contains("turns update failed"));

        for _ in 0..200 {
            if loop_.active_turn().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(notice_count.load(Ordering::SeqCst), 1);
        let notices = notices.lock().expect("lock");
        assert!(matches!(notices[0].terminal, TurnTerminal::Failed { .. }));
    }
}

#[cfg(test)]
mod p3_0_fail_closed_tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use crate::session_input::SessionTurnInput;
    use qaqh_protocol::{PermissionGrantScope, TurnId, TurnTerminal};
    use qaqh_protocol::{PermissionRequestView, SessionEvent, SessionEventFrame};
    use qaqh_session::db as db_store;
    use qaqh_session::owner::{OwnerDirectory, SessionOwner};

    use crate::provider_job::ProviderRequestSpec;
    use crate::session_loop::{PermissionAnswer, SessionLoop, TurnTerminalNotice};
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    fn trigger_msg(id: &str, text: &str) -> SessionTurnInput {
        SessionTurnInput {
            text: text.to_string(),
            message_id: Some(id.to_string()),
            ..Default::default()
        }
    }

    fn sse_server() -> (tiny_http::Server, String) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let addr = format!("http://{}", server.server_addr());
        (server, addr)
    }

    fn spawn_seq_sse(
        server: tiny_http::Server,
        bodies: Vec<String>,
        requests: Arc<Mutex<Vec<String>>>,
    ) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            let mut queue = bodies.into_iter();
            for mut request in server.incoming_requests() {
                let mut req_body = String::new();
                let _ = std::io::Read::read_to_string(request.as_reader(), &mut req_body);
                requests.lock().expect("lock").push(req_body);
                let body = queue.next().unwrap_or_else(|| {
                    concat!(
                        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
                        "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n",
                        "data: [DONE]\n\n",
                    )
                    .to_string()
                });
                let _ = request
                    .respond(tiny_http::Response::from_string(body).with_header(header.clone()));
            }
        });
    }

    fn spawn_gated_sse(server: tiny_http::Server, body: String, release: Arc<AtomicBool>) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            for request in server.incoming_requests() {
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                let _ = request.respond(
                    tiny_http::Response::from_string(body.clone()).with_header(header.clone()),
                );
            }
        });
    }

    async fn setup_loop(
        dir: &std::path::Path,
        session_id: &str,
        base_url: &str,
    ) -> (Arc<SessionLoop>, Arc<OwnerDirectory>, Arc<SessionOwner>) {
        let owners = Arc::new(OwnerDirectory::open(dir.join("qaqh.db")).expect("open"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: session_id.into(),
                parent_session_id: None,
                title: "p3-0".into(),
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
            session_id,
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tool_exec::exec_session::ExecSessionManager::new()),
        ));
        let mut provider = qaqh_llm::ProviderConfig::chat(
            base_url,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
            qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config_schema::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new(
            session_id,
            Arc::clone(&owner),
            port,
            spec,
            dir.to_path_buf(),
        );
        (loop_, owners, owner)
    }

    async fn wait_failed_and_idle(
        rx: &mut tokio::sync::broadcast::Receiver<Arc<SessionEventFrame>>,
    ) -> (String, String) {
        let mut error_pair = None;
        let mut got_idle = false;
        while error_pair.is_none() || !got_idle {
            match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
                Ok(Ok(frame)) => match (*frame).event.clone() {
                    SessionEvent::TurnFinished {
                        terminal: TurnTerminal::Failed { code, message },
                        ..
                    } => {
                        error_pair = Some((code, message));
                    }
                    SessionEvent::ActivityChanged {
                        activity: qaqh_protocol::ActivityState::Idle,
                        ..
                    } => {
                        got_idle = true;
                    }
                    _ => {}
                },
                Ok(Err(error)) => panic!("event channel: {error}"),
                Err(_) => {
                    panic!("timed out waiting for TurnFinished(Failed) + ActivityChanged(Idle)")
                }
            }
        }
        error_pair.expect("error pair")
    }

    #[tokio::test]
    async fn interrupt_persist_failure_unlocks_ui_and_notifies_terminal_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (server, base_url) = sse_server();
        let requests = Arc::new(Mutex::new(Vec::new()));
        spawn_seq_sse(server, vec![], Arc::clone(&requests));
        let (loop_, owners, owner) = setup_loop(dir.path(), "SES-INT-FAIL", &base_url).await;
        let mut rx = owner.subscribe_v3();

        let notice_count = Arc::new(AtomicUsize::new(0));
        let notices: Arc<Mutex<Vec<TurnTerminalNotice>>> = Arc::new(Mutex::new(Vec::new()));
        let count_hook = Arc::clone(&notice_count);
        let notices_hook = Arc::clone(&notices);
        loop_.set_terminal_port(Arc::new(move |notice| {
            count_hook.fetch_add(1, Ordering::SeqCst);
            notices_hook.lock().expect("lock").push(notice);
        }));

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_input_insert BEFORE INSERT ON blocks WHEN NEW.kind = 'user' \
                     BEGIN SELECT RAISE(ABORT, 'simulated input persist failure'); END;\
                     CREATE TRIGGER block_turn_update BEFORE UPDATE ON turns \
                     BEGIN SELECT RAISE(ABORT, 'simulated interrupt finish_turn failure'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject triggers");

        loop_
            .send_input(trigger_msg("IN-INT-FAIL", "触发 interrupt 落库失败"))
            .expect("send input");

        let (code, message) = wait_failed_and_idle(&mut rx).await;
        assert_eq!(code, "response_persist_failed");
        assert!(
            message.contains("crash")
                && message.contains("simulated interrupt finish_turn failure"),
            "必须保留中断原因与终态写库失败原因: {message}"
        );

        for _ in 0..200 {
            if loop_.active_turn().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loop_.active_turn().is_none());
        assert_eq!(notice_count.load(Ordering::SeqCst), 1);
        assert!(matches!(
            notices.lock().expect("lock")[0].terminal,
            TurnTerminal::Failed { .. }
        ));
    }

    #[tokio::test]
    async fn declare_persist_failure_aborts_tool_dispatch_and_fails_turn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("must-not-run.txt");
        let tool_call = serde_json::json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call-declare-fail",
                        "type": "function",
                        "function": {
                            "name": "exec_command",
                            "arguments": serde_json::json!({
                                "cmd": format!("echo ran > {}", marker.display())
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let done = serde_json::json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        });
        let sse = format!("data: {tool_call}\n\ndata: {done}\n\ndata: [DONE]\n\n");
        let (server, base_url) = sse_server();
        let requests = Arc::new(Mutex::new(Vec::new()));
        spawn_seq_sse(server, vec![sse], Arc::clone(&requests));
        let (loop_, owners, owner) = setup_loop(dir.path(), "SES-DECL-FAIL", &base_url).await;
        let mut rx = owner.subscribe_v3();

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_tool_call_block BEFORE INSERT ON blocks WHEN NEW.kind = 'tool_call' \
                     BEGIN SELECT RAISE(ABORT, 'simulated tool_call block failure'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject trigger");

        loop_
            .send_input(trigger_msg("IN-DECL-FAIL", "触发 declare 落库失败"))
            .expect("send input");

        let (code, message) = wait_failed_and_idle(&mut rx).await;
        assert_eq!(code, "response_persist_failed");
        assert!(
            message.contains("simulated tool_call block failure"),
            "{message}"
        );
        assert!(!marker.exists(), "declare 写库失败后严禁继续派发执行工具");
        assert_eq!(requests.lock().expect("lock").len(), 1);
    }

    #[tokio::test]
    async fn inject_failed_tool_results_persist_failure_aborts_retry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let delta = serde_json::json!({"choices":[{"index":0,"delta":{"content":"我先看下"},"finish_reason":null}]});
        let tool = serde_json::json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_cut","type":"function","function":{"name":"read","arguments":"{\"path\":\"a"}}]}}]});
        let err_frame =
            serde_json::json!({"error":{"code":"server_error","message":"upstream cut"}});
        let sse = format!("data: {delta}\n\ndata: {tool}\n\ndata: {err_frame}\n\n");
        let (server, base_url) = sse_server();
        let requests = Arc::new(Mutex::new(Vec::new()));
        spawn_seq_sse(server, vec![sse], Arc::clone(&requests));
        let (loop_, owners, owner) = setup_loop(dir.path(), "SES-INJ-FAIL", &base_url).await;
        let mut rx = owner.subscribe_v3();

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_tool_result_entry BEFORE UPDATE OF output_text ON tool_calls WHEN NEW.output_text IS NOT NULL \
                     BEGIN SELECT RAISE(ABORT, 'simulated inject tool_result failure'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject trigger");

        loop_
            .send_input(trigger_msg("IN-INJ-FAIL", "触发 B 路重试注入失败"))
            .expect("send input");

        let (code, message) = wait_failed_and_idle(&mut rx).await;
        assert_eq!(code, "response_persist_failed");
        assert!(
            message.contains("simulated inject tool_result failure"),
            "{message}"
        );
        assert_eq!(
            requests.lock().expect("lock").len(),
            1,
            "inject_failed_tool_results 写库失败后严禁把未落库消息塞进 messages 发起重试"
        );
    }

    #[tokio::test]
    async fn interaction_requested_rollback_clears_permission_and_ask_slots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        let (server, base_url) = sse_server();
        let release = Arc::new(AtomicBool::new(false));
        spawn_gated_sse(server, sse_body, Arc::clone(&release));
        let (loop_, owners, owner) = setup_loop(dir.path(), "SES-ROLLBACK", &base_url).await;
        let mut rx = owner.subscribe_v3();

        loop_
            .send_input(trigger_msg("IN-RB", "保活一个活跃回合"))
            .expect("send input");
        for _ in 0..200 {
            if loop_.active_turn().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let turn_id = loop_.active_turn().expect("active turn");
        let turn = TurnId::new(turn_id).expect("active turn id is loop-generated");

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_interaction_insert BEFORE INSERT ON interactions \
                     BEGIN SELECT RAISE(ABORT, 'simulated interaction_requested failure'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject trigger");

        let details = PermissionRequestView {
            tool_name: "exec_command".into(),
            action_summary: Some("echo hi".into()),
            justification: None,
            reason: "test".into(),
            paths: vec![],
            category: "exec".into(),
            level: 2,
            risk: "medium".into(),
            consequence: "runs shell".into(),
        };

        let perm_res = loop_
            .raise_permission(
                &turn,
                "call-rb-perm",
                &details,
                &crate::tool_job::GrantOffer::default(),
            )
            .await;
        assert!(perm_res.is_err(), "interaction_requested 失败必须返回 Err");
        assert_eq!(
            loop_.test_pending_slot_counts(),
            (0, 0, 0),
            "raise_permission 失败回滚不得泄漏 permissions 或 active.pending_interactions"
        );

        let ask_input = serde_json::json!({
            "input": "ASK v1\nQuestion: 选哪一项？\nOptions:\n- A\n- B"
        });
        let ask_res = loop_.raise_ask(&turn, "call-rb-ask", &ask_input).await;
        assert!(
            ask_res.is_err(),
            "raise_ask interaction_requested 失败必须返回 Err"
        );
        assert_eq!(
            loop_.test_pending_slot_counts(),
            (0, 0, 0),
            "raise_ask 失败回滚不得泄漏 asks 或 active.pending_interactions"
        );

        release.store(true, Ordering::SeqCst);
        loop {
            if matches!(
                tokio::time::timeout(Duration::from_secs(5), rx.recv()).await,
                Ok(Ok(frame)) if matches!(frame.event, SessionEvent::TurnFinished { .. })
            ) {
                break;
            }
        }
    }

    #[tokio::test]
    async fn interaction_resolved_failure_aborts_permission_and_prevents_ghost_card() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("ghost-exec.txt");
        let tool_call = serde_json::json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call-resolve-fail",
                        "type": "function",
                        "function": {
                            "name": "exec_command",
                            "arguments": serde_json::json!({
                                "cmd": format!("echo ghost > {}", marker.display()),
                                "escalate_reason": "test interaction_resolved fail-closed"
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        let done = serde_json::json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        });
        let sse = format!("data: {tool_call}\n\ndata: {done}\n\ndata: [DONE]\n\n");
        let (server, base_url) = sse_server();
        let requests = Arc::new(Mutex::new(Vec::new()));
        spawn_seq_sse(server, vec![sse], Arc::clone(&requests));
        let (loop_, owners, owner) = setup_loop(dir.path(), "SES-RES-FAIL", &base_url).await;
        let mut rx = owner.subscribe_v3();

        loop_
            .send_input(trigger_msg("IN-RES-FAIL", "触发权限应答写库失败"))
            .expect("send input");

        for _ in 0..500 {
            let state = owner.snapshot().await.expect("snapshot");
            let value = serde_json::to_value(state).expect("json");
            if value["activity"] == "waiting_user"
                && value["pending_interactions"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        owners
            .db()
            .write_blocking(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_interaction_update BEFORE UPDATE ON interactions \
                     BEGIN SELECT RAISE(ABORT, 'simulated interaction_resolved failure'); END;",
                )
                .map_err(qaqh_session::db::DbError::from)
            })
            .expect("inject trigger");

        assert!(loop_.respond_permission(
            "call-resolve-fail",
            PermissionAnswer {
                approved: true,
                trust_folder: false,
                scope: PermissionGrantScope::Once,
            },
        ));

        let (code, message) = wait_failed_and_idle(&mut rx).await;
        assert_eq!(code, "response_persist_failed");
        assert!(
            message.contains("simulated interaction_resolved failure"),
            "{message}"
        );
        assert!(
            !marker.exists(),
            "interaction_resolved 失败后严禁继续执行工具制造幽灵审批卡"
        );
    }
}
