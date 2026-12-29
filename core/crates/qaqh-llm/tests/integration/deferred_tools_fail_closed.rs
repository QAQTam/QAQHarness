use std::sync::atomic::Ordering;

use qaqh_config_schema::provider::DeferredToolsMode;
use qaqh_llm::model::Message;
use qaqh_llm::{ProviderConfig, StreamEvent};
use qaqh_tool_core::{ToolDef, ToolFunction};
use serde_json::json;

use crate::common::mock_server::{MockServer, SseChunk};

fn sample_tool(name: &str, description: &str) -> ToolDef {
    ToolDef {
        call_type: "function".to_string(),
        function: ToolFunction {
            name: name.to_string(),
            description: description.to_string(),
            parameters: json!({
                "type": "object",
                "properties": {},
            }),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_tool_search_http_400_fails_closed_without_retry_or_fallback() {
    let mock = MockServer::new(vec![SseChunk::error(
        400,
        "unsupported tool type: tool_search",
    )]);
    let mut provider = ProviderConfig::responses(&mock.base_url(), "test", "gpt-5.4", None);
    provider.deferred_tools_mode = DeferredToolsMode::ResponsesToolSearch;

    let mut events = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("list worktrees")],
        Some(vec![sample_tool("read", "read file")]),
        Some(vec![sample_tool("worktree_list", "list worktrees")]),
        4096,
        None,
        None,
        None,
        &mut |event| events.push(event),
    )
    .await;

    assert!(result.is_err(), "HTTP 400 in native mode must return Err");
    assert_eq!(
        mock.request_count.load(Ordering::SeqCst),
        1,
        "native mode HTTP 400 must fail closed without retrying or falling back to append_tools"
    );
    let sent: serde_json::Value = serde_json::from_str(
        mock.last_request_body
            .lock()
            .unwrap()
            .as_deref()
            .expect("captured body"),
    )
    .expect("json body");
    let tools = sent["tools"].as_array().expect("tools array");
    assert!(
        tools
            .iter()
            .any(|tool| tool.get("type").and_then(|v| v.as_str()) == Some("tool_search")),
        "expected native tool_search declaration in request body: {sent}"
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool.get("defer_loading").and_then(|v| v.as_bool()) == Some(true)),
        "expected defer_loading=true on deferred tool in request body: {sent}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Error { .. })),
        "error event must be surfaced"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_tool_reference_http_422_fails_closed_without_retry_or_fallback() {
    let mock = MockServer::new(vec![SseChunk::error(
        422,
        "unknown field: defer_loading",
    )]);
    let mut provider = ProviderConfig::messages(&mock.base_url(), "test", "claude-sonnet-4-5", None);
    provider.deferred_tools_mode = DeferredToolsMode::MessagesToolReference;

    let mut events = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("list worktrees")],
        Some(vec![sample_tool("read", "read file")]),
        Some(vec![sample_tool("worktree_list", "list worktrees")]),
        4096,
        None,
        None,
        None,
        &mut |event| events.push(event),
    )
    .await;

    assert!(result.is_err(), "HTTP 422 in native mode must return Err");
    assert_eq!(
        mock.request_count.load(Ordering::SeqCst),
        1,
        "native mode HTTP 422 must fail closed without retrying or falling back to append_tools"
    );
    let sent: serde_json::Value = serde_json::from_str(
        mock.last_request_body
            .lock()
            .unwrap()
            .as_deref()
            .expect("captured body"),
    )
    .expect("json body");
    let tools = sent["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "read");
    assert!(tools[0].get("defer_loading").is_none());
    assert_eq!(tools[1]["name"], "worktree_list");
    assert_eq!(tools[1]["defer_loading"], true);
}
