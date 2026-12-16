#![cfg_attr(not(test), forbid(unsafe_code))]

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use qaqh_protocol::PermissionGrantScope;
    use qaqh_session::db as db_store;
    use qaqh_session::owner::OwnerDirectory;

    use crate::provider_job::ProviderRequestSpec;
    use crate::session_input::SessionTurnInput;
    use crate::session_loop::{PermissionAnswer, SessionLoop};
    use crate::tool_job::{ToolPolicySnapshot, WorkspaceToolPort};

    const STOP_SSE: &str = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
        "\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );

    fn spawn_seq_sse(server: tiny_http::Server, bodies: Vec<String>) {
        std::thread::spawn(move || {
            let header =
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"text/event-stream"[..])
                    .expect("header");
            let mut queue = bodies.into_iter();
            for request in server.incoming_requests() {
                let body = queue.next().unwrap_or_else(|| STOP_SSE.to_string());
                let _ = request
                    .respond(tiny_http::Response::from_string(body).with_header(header.clone()));
            }
        });
    }

    fn tool_calls_sse(call_id: &str, cmd: &str) -> String {
        let tool_call = serde_json::json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": "exec_command",
                            "arguments": serde_json::json!({
                                "cmd": cmd,
                                "with_escalated_permissions": true,
                                "justification": "test permission rejection"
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
        format!("data: {tool_call}\n\ndata: {done}\n\ndata: [DONE]\n\n")
    }

    async fn sandboxed_loop(
        dir: &std::path::Path,
        first_response: String,
    ) -> (Arc<SessionLoop>, Arc<OwnerDirectory>) {
        let owners = Arc::new(OwnerDirectory::open(dir.join("qaqh.db")).expect("open owners db"));
        let owner = owners
            .create_session(db_store::sessions::NewSession {
                session_id: "SES-REJECT".into(),
                parent_session_id: None,
                title: "reject-verify".into(),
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
        let manager = qaqh_tools::workspace::registration::build_tool_manager(std::sync::Arc::new(
            qaqh_tools::workspace::todo::MemoryTodoHost::default(),
        ));
        let port = Arc::new(WorkspaceToolPort::new(
            "SES-REJECT",
            manager,
            ToolPolicySnapshot::workspace_write(dir.join("ws")),
            owner.lifecycle(),
            Arc::new(qaqh_tools::process::exec_session::ExecSessionManager::new()),
        ));
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind");
        let addr = format!("http://{}", server.server_addr());
        spawn_seq_sse(server, vec![first_response]);
        let mut provider = qaqh_llm::ProviderConfig::chat(
            &addr,
            "sk-test",
            "test-model",
            None,
            None,
            qaqh_config::provider::ThinkingParamMode::OpenAi,
            qaqh_config::provider::CacheTokenField::PromptCacheHitTokens,
            true,
            None,
        );
        provider.retry = Some(qaqh_config::provider::RetrySpec {
            max_retries: 1,
            ..Default::default()
        });
        let spec = ProviderRequestSpec::new(provider, 1024);
        let loop_ = SessionLoop::new("SES-REJECT", owner, port, spec, dir.to_path_buf());
        (loop_, owners)
    }

    async fn send_trigger(loop_: &Arc<SessionLoop>, text: &str) {
        loop_
            .send_input(SessionTurnInput {
                text: text.to_string(),
                message_id: Some(format!("IN-{text}")),
                ..Default::default()
            })
            .expect("send input");
    }

    async fn wait_for(
        owners: &OwnerDirectory,
        predicate: impl Fn(&serde_json::Value) -> bool,
    ) -> serde_json::Value {
        let owner = owners.get_or_create("SES-REJECT");
        let mut last = serde_json::Value::Null;
        for _ in 0..500 {
            let state = owner.snapshot().await.expect("snapshot");
            let value = serde_json::to_value(state).expect("serialize snapshot");
            if predicate(&value) {
                return value;
            }
            last = value;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not met within polling window: {last}");
    }

    async fn wait_permission_card(owners: &OwnerDirectory) {
        wait_for(owners, |v| {
            v["activity"] == "waiting_user"
                && v["pending_interactions"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
        })
        .await;
    }

    #[tokio::test]
    async fn user_reject_denies_exec_and_the_command_never_runs() {
        let dir = tempfile::tempdir().expect("tempdir");

        let marker = dir.path().join("executed-marker.txt");
        let cmd = format!("echo marker-written > {}", marker.display());
        let (loop_, owners) =
            sandboxed_loop(dir.path(), tool_calls_sse("call-permission-reject", &cmd)).await;
        send_trigger(&loop_, "需要执行命令").await;

        wait_permission_card(&owners).await;

        let delivered = loop_.respond_permission(
            "call-permission-reject",
            PermissionAnswer {
                approved: false,
                trust_folder: false,
                scope: PermissionGrantScope::Once,
            },
        );
        assert!(delivered, "pending 权限必须接住拒绝应答");

        let settled = wait_for(&owners, |v| {
            v["turns"]
                .as_array()
                .is_some_and(|turns| turns.first().is_some_and(|t| !t["terminal"].is_null()))
        })
        .await;

        let call = &settled["tool_calls"][0];
        assert_eq!(call["status"], "Failed", "拒绝必须按失败结算: {call}");
        assert_eq!(call["failure"]["code"], "permission_denied");
        assert!(
            call["failure"]["summary"]
                .as_str()
                .is_some_and(|summary| summary.contains("denied by user")),
            "拒绝原因必须进入脱敏失败卡: {}",
            call["failure"]
        );
        assert!(
            settled["turns"][0]["terminal"].get("Cancelled").is_none(),
            "用户拒绝 ≠ 回合取消: {}",
            settled["turns"][0]["terminal"]
        );

        assert!(
            !marker.exists(),
            "拒绝后 exec_command 不得执行,但侧效文件出现了"
        );

        assert!(
            serde_json::to_string(&settled)
                .expect("serialize")
                .contains("denied by user"),
            "模型可见的工具结果必须如实说被拒绝"
        );

        assert_eq!(settled["activity"], "idle");
        assert!(
            settled["pending_interactions"]
                .as_array()
                .is_none_or(|items| items.is_empty()),
            "拒绝后交互不得残留 pending"
        );
    }

    #[tokio::test]
    async fn reject_after_cancel_sweep_is_swallowed_and_recorded_as_cancelled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (loop_, owners) = sandboxed_loop(
            dir.path(),
            tool_calls_sse("call-permission-cancel", "echo should-not-run"),
        )
        .await;
        send_trigger(&loop_, "需要执行命令").await;
        wait_permission_card(&owners).await;

        let active_state = wait_for(&owners, |v| {
            v["turns"]
                .as_array()
                .is_some_and(|turns| turns.iter().any(|turn| turn["terminal"].is_null()))
        })
        .await;
        let turn_id = active_state["turns"]
            .as_array()
            .expect("turns")
            .iter()
            .rev()
            .find(|turn| turn["terminal"].is_null())
            .and_then(|turn| turn["turn_id"].as_str())
            .expect("active turn id")
            .to_string();

        assert!(loop_.cancel_turn(Some(&turn_id)));
        wait_for(&owners, |v| {
            v["tool_calls"]
                .as_array()
                .is_some_and(|calls| calls.iter().any(|call| call["status"] == "Cancelled"))
        })
        .await;

        let delivered = loop_.respond_permission(
            "call-permission-cancel",
            PermissionAnswer {
                approved: false,
                trust_folder: false,
                scope: PermissionGrantScope::Once,
            },
        );
        assert!(!delivered, "清扫后的拒绝应答应无处投递");

        let settled = wait_for(&owners, |v| {
            v["turns"][0]["terminal"]["cancelled"].is_object()
        })
        .await;

        assert_eq!(
            settled["tool_calls"][0]["status"], "Cancelled",
            "拒绝被记成取消——前后不一的记录缺陷"
        );
        assert!(
            !serde_json::to_string(&settled)
                .expect("serialize")
                .contains("denied by user"),
            "拒绝语义彻底丢失,模型只能看到 cancelled"
        );
    }
}
