
use crate::common::mock_server::{self, MockServer, SseChunk};

use qaqh_llm::{ProviderConfig, RetryPolicy, StreamEvent};
use qaqh_llm::{ContentPart, Message, Role};
use qaqh_tool_core::{ToolDef, ToolFunction, ToolOutputPayload};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn make_provider(mock: &MockServer) -> ProviderConfig {
    ProviderConfig::chat(
        &mock.base_url(),
        "sk-test-key",
        "test-model",
        None,
        None,
        Default::default(),
        Default::default(),
        false,
        None,
    )
}

async fn collect_events(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
) -> Vec<StreamEvent> {
    collect_events_with_effort(provider, messages, tools, Some("high".into())).await
}

async fn collect_events_with_effort(
    provider: &ProviderConfig,
    messages: Vec<Message>,
    tools: Option<Vec<ToolDef>>,
    effort: Option<String>,
) -> Vec<StreamEvent> {
    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        provider,
        messages,
        tools,
        None,
        4096,
        effort,
        None,
        None,
        &mut |ev| events.push(ev),
    )
    .await;
    assert!(result.is_ok(), "chat_stream failed: {:?}", result);
    events
}

fn event_text(ev: &StreamEvent) -> Option<&str> {
    match ev {
        StreamEvent::ContentDelta(t) => Some(t.as_str()),
        _ => None,
    }
}

fn event_reasoning(ev: &StreamEvent) -> Option<&str> {
    match ev {
        StreamEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
        _ => None,
    }
}

fn event_reasoning_kind(ev: &StreamEvent) -> Option<qaqh_llm::model::ReasoningKind> {
    match ev {
        StreamEvent::ReasoningDelta { kind, .. } => Some(*kind),
        _ => None,
    }
}

fn event_done(ev: &StreamEvent) -> Option<&qaqh_llm::model::Message> {
    match ev {
        StreamEvent::Done { raw_message, .. } => Some(raw_message),
        _ => None,
    }
}

fn _event_error(ev: &StreamEvent) -> Option<(&str, qaqh_llm::ErrorKind)> {
    match ev {
        StreamEvent::Error { kind, message } => Some((message.as_str(), *kind)),
        _ => None,
    }
}

fn _event_retrying(ev: &StreamEvent) -> Option<(u32, u32)> {
    match ev {
        StreamEvent::Retrying {
            attempt,
            max_retries,
            ..
        } => Some((*attempt, *max_retries)),
        _ => None,
    }
}

fn event_tool_progress(ev: &StreamEvent) -> Option<(usize, &str, &str)> {
    match ev {
        StreamEvent::ToolCallProgress {
            index, id, name, ..
        } => Some((*index, id.as_str(), name.as_str())),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn basic_text_stream() {
    let scenario = vec![
        SseChunk::text("Hello,"),
        SseChunk::text(" world!"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let messages = vec![Message::user("Say hi")];

    let events = collect_events(&provider, messages, None).await;

    let texts: Vec<&str> = events.iter().filter_map(event_text).collect();
    assert_eq!(texts, vec!["Hello,", " world!"]);

    let done_msg = events.iter().find_map(event_done);
    assert!(done_msg.is_some(), "should have a Done event");
    let msg = done_msg.unwrap();
    assert!(msg.role.is_assistant());
    let combined: String = msg
        .parts
        .iter()
        .filter_map(|b| match b {
            ContentPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(combined, "Hello, world!");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn literal_think_tag_in_content_stays_in_answer() {
    let scenario = vec![
        SseChunk::text("用法示例：在配置里写 <think> 即可开启。"),
        SseChunk::text(" 之后是正常收尾正文，一直到句末。"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("explain")], None).await;

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::ReasoningDelta { .. })),
        "literal <think> in content must not emit reasoning frames: {events:?}"
    );
    let combined: String = events.iter().filter_map(event_text).collect();
    assert_eq!(
        combined,
        "用法示例：在配置里写 <think> 即可开启。 之后是正常收尾正文，一直到句末。"
    );
    let msg = events.iter().find_map(event_done).unwrap();
    assert!(
        !msg.parts
            .iter()
            .any(|b| matches!(b, ContentPart::Reasoning { .. })),
        "Done must not carry a Reasoning block for literal <think> text"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_initial_response_is_not_treated_as_transport_timeout() {
    let scenario = vec![
        SseChunk::delay_ms(150),
        SseChunk::text("Delayed response"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let events = collect_events(&provider, vec![Message::user("Wait for it")], None).await;

    let texts: Vec<&str> = events.iter().filter_map(event_text).collect();
    assert_eq!(texts, vec!["Delayed response"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_then_text() {
    let scenario = vec![
        SseChunk::reasoning("Let me think about this..."),
        SseChunk::text("The answer is 42."),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("What is 6*7?")], None).await;

    let reasoning: Vec<&str> = events.iter().filter_map(event_reasoning).collect();
    assert_eq!(reasoning, vec!["Let me think about this..."]);

    let texts: Vec<&str> = events.iter().filter_map(event_text).collect();
    assert_eq!(texts, vec!["The answer is 42."]);

    let done_msg = events.iter().find_map(event_done).unwrap();
    let has_reasoning = done_msg
        .parts
        .iter()
        .any(|b| matches!(b, ContentPart::Reasoning { .. }));
    assert!(has_reasoning, "Done should include reasoning block");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_tool_call() {
    let scenario = vec![
        SseChunk::tool_call(0, "call_abc", "read", r#"{"path":"#),
        SseChunk::tool_call(0, "call_abc", "read", r#""test.txt"}"#),
        SseChunk::finish("tool_calls", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("Read test.txt")], None).await;

    let tool_events: Vec<(usize, &str, &str)> =
        events.iter().filter_map(event_tool_progress).collect();
    assert!(
        !tool_events.is_empty(),
        "should have tool call progress events"
    );
    assert_eq!(tool_events[0].0, 0, "index should be 0");
    assert_eq!(tool_events[0].2, "read");

    let done_msg = events.iter().find_map(event_done).unwrap();
    let tool_blocks: Vec<&ContentPart> = done_msg
        .parts
        .iter()
        .filter(|b| matches!(b, ContentPart::ToolCall(qaqh_llm::ToolCall { .. })))
        .collect();
    assert_eq!(tool_blocks.len(), 1, "should have 1 ToolUse block");
    if let ContentPart::ToolCall(qaqh_llm::ToolCall {
        id,
        name,
        arguments: input,
        ..
    }) = &tool_blocks[0]
    {
        assert_eq!(id.as_deref(), Some("call_abc"));
        assert_eq!(name, "read");
        assert_eq!(input["path"], "test.txt");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finish_with_usage() {
    let scenario = vec![
        SseChunk::text("Hello"),
        SseChunk::finish("stop", Some(mock_server::usage(10, 20))),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("Hi")], None).await;

    let done_ev = events
        .iter()
        .find(|ev| matches!(ev, StreamEvent::Done { .. }))
        .unwrap();
    match done_ev {
        StreamEvent::Done {
            usage, stop_reason, ..
        } => {
            let u = usage.clone().expect("usage should be present");
            assert_eq!(u.prompt_tokens, 10);
            assert_eq!(u.completion_tokens, 20);
            assert_eq!(u.total_tokens, 30);
            assert_eq!(stop_reason.as_deref(), Some("stop"));
        }
        _ => unreachable!(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_and_emits_stream_usage_with_cache_details() {
    let scenario = vec![
        SseChunk::text("Hello"),

        SseChunk::finish("stop", None),
        SseChunk::Data(json!({
            "choices": [],
            "usage": mock_server::usage_with_cache(100, 20, 80, 20),
        })),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock).with_stream_usage(true);
    let events = collect_events(&provider, vec![Message::user("Hi")], None).await;

    let request = mock
        .last_request_body
        .lock()
        .expect("request lock")
        .clone()
        .expect("request body");
    let request: serde_json::Value = serde_json::from_str(&request).expect("request JSON");
    assert_eq!(request["stream_options"]["include_usage"], true);

    let usage = events.iter().find_map(|event| match event {
        StreamEvent::UsageUpdate(usage) => Some(usage),
        _ => None,
    });
    let usage = usage.expect("usage update");
    assert_eq!(usage.prompt_tokens, 100);
    assert_eq!(usage.completion_tokens, 20);
    assert_eq!(usage.prompt_cache_hit_tokens, 80);
    assert_eq!(usage.prompt_cache_miss_tokens, 20);
    assert_eq!(usage.reasoning_tokens, 7);
    assert_eq!(usage.cache_usage_reported, Some(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_error_401() {
    let scenario = vec![SseChunk::error(401, "Invalid API key: sk-test-key")];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let mut events = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |event| events.push(event),
    ).await;
    assert!(result.is_err(), "401 should return error");
    let err = result.unwrap_err().to_string();
    assert!(err.contains("401"), "error should mention 401");
    let provider_error = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Error { kind, message } => Some((*kind, message)),
            _ => None,
        })
        .expect("provider error event");
    assert_eq!(provider_error.0, qaqh_llm::ErrorKind::Authentication);
    assert!(provider_error.1.contains("authentication failed"));
    assert!(!provider_error.1.contains("sk-test-key"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_text_only_overflow_reports_structured_error_kind() {
    let body = r#"{"error":{"type":"invalid_request_error","message":"This model's maximum context length is 8192 tokens, however you requested 21000 tokens."}}"#;
    let mock = MockServer::new(vec![SseChunk::error(400, body)]);

    for (label, provider) in [
        ("openai", make_provider(&mock)),
        ("anthropic", make_anthropic_provider(&mock)),
        ("responses", make_responses_provider(&mock)),
    ] {
        let mut events = Vec::new();
        let result = qaqh_llm::chat_stream(
            &provider,
            vec![Message::user("hi")],
            None,
            None,
            4096,
            None,
            None,
            None,
            &mut |event| events.push(event),
        ).await;
        assert!(result.is_err(), "{label}: overflow must fail the request");
        let kinds: Vec<qaqh_llm::ErrorKind> = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Error { kind, .. } => Some(*kind),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            vec![qaqh_llm::ErrorKind::ContextLengthExceeded],
            "{label}: 超限须由 gate 分类，而不是留给调用方认字；events={events:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_http_error_401_does_not_leak_body() {

    let scenario = vec![SseChunk::error(401, "Invalid API key: sk-real-secret")];
    let mock = MockServer::new(scenario);
    let provider = ProviderConfig::responses(&mock.base_url(), "sk-test-key", "test-model", None);
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |_| {},
    ).await;
    assert!(result.is_err(), "401 should return error");
    let err = result.unwrap_err().to_string();
    assert!(err.contains("401"), "error should mention 401: {err}");
    assert!(
        !err.contains("sk-real-secret"),
        "credential material must not leak into error output: {err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_then_success() {
    let scenarios = vec![
        vec![SseChunk::error(429, "rate limit")],
        vec![
            SseChunk::text("Success after retry!"),
            SseChunk::finish("stop", None),
            SseChunk::done(),
        ],
    ];
    let mock = MockServer::new_sequential(scenarios);
    let provider = make_provider(&mock);
    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("retry test")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok(), "should succeed after retry");
    let texts: Vec<&str> = events.iter().filter_map(event_text).collect();
    assert_eq!(texts, vec!["Success after retry!"], "should get final text");
    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, StreamEvent::Retrying { .. })),
        "should have retry event"
    );
    assert!(
        mock.request_count.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "should retry at least once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_stream() {
    let scenario = vec![
        SseChunk::text("Starting..."),
        SseChunk::delay_ms(500),
        SseChunk::text("more"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    let mut events: Vec<StreamEvent> = Vec::new();

    let handle = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("cancel test runtime");
        let _ = rt.block_on(qaqh_llm::chat_stream(
            &provider,
            vec![Message::user("cancel me")],
            None,
            None,
            4096,
            None,
            None,
            Some(&cancel_flag),
            &mut |ev| {
                match &ev {
                    StreamEvent::ContentDelta(t) if t == "Starting..." => {
                        cancel_flag.store(true, Ordering::SeqCst);
                    }
                    _ => {}
                }
                events.push(ev);
            },
        ));
        events
    });

    let events = handle.join().unwrap();
    let _has_cancel_error = events.iter().any(|ev| match ev {
        StreamEvent::Error { kind, message } => {
            *kind == qaqh_llm::ErrorKind::Cancelled || message.contains("cancelled")
        }
        _ => false,
    });

    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, StreamEvent::ContentDelta(_))),
        "should have at least first chunk"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_are_sent_correctly() {
    let scenario = vec![
        SseChunk::text("Echo: "),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let messages = vec![Message::system("Be helpful"), Message::user("Say echo")];
    let _events = collect_events(&provider, messages, None).await;

    let req_json = mock.last_request_json().expect("should have request body");
    assert_eq!(req_json["model"], "test-model");
    assert_eq!(req_json["stream"], true);
    let msgs = req_json["messages"]
        .as_array()
        .expect("should have messages");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "Be helpful");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "Say echo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tools_are_sent_in_request() {
    let scenario = vec![
        SseChunk::tool_call(0, "tc_1", "read", r#"{"path": "foo.txt"}"#),
        SseChunk::finish("tool_calls", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let tools = vec![ToolDef {
        call_type: "function".into(),
        function: ToolFunction {
            name: "read".into(),
            description: "Read a file".into(),
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        },
    }];

    let _events = collect_events(&provider, vec![Message::user("read foo")], Some(tools)).await;
    let req_json = mock.last_request_json().expect("should have request body");
    let tools_sent = req_json["tools"].as_array().expect("should have tools");
    assert_eq!(tools_sent.len(), 1);
    assert_eq!(tools_sent[0]["function"]["name"], "read");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openrouter_tool_history_uses_strict_compatible_shape() {
    let scenario = vec![
        SseChunk::text("Tool result received."),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock).with_openrouter_compat();
    let messages = vec![
        Message::user("Read the configuration"),
        Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![
                ContentPart::reasoning_with_kind("private chain".to_string(), Some(qaqh_llm::model::ReasoningKind::Text)),
                ContentPart::tool_use("call_1", "read", json!({"path": "config.toml"})),
            ],
},
        Message::tool("call_1", "contents", true),
    ];
    let tools = vec![ToolDef {
        call_type: "function".into(),
        function: ToolFunction {
            name: "read".into(),
            description: "Read a file".into(),
            parameters: json!({"type": "object"}),
        },
    }];

    let _events = collect_events(&provider, messages, Some(tools)).await;
    let request = mock.last_request_json().expect("request body");
    assert_eq!(request["provider"]["require_parameters"], true);
    assert!(request.get("thinking").is_none());
    assert!(request.get("reasoning_effort").is_none());

    let assistant = &request["messages"][1];
    assert_eq!(assistant["content"], serde_json::Value::Null);
    assert!(assistant["tool_calls"].is_array());
    assert!(assistant.get("reasoning_content").is_none());
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn default_provider_tool_history_is_unchanged() {
    let scenario = vec![
        SseChunk::text("ok"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let messages = vec![
        Message::user("Read the configuration"),
        Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![ContentPart::tool_use("call_1", "read", json!({"path": "config.toml"}))],
},
    ];
    let _events = collect_events(&provider, messages, None).await;
    let request = mock.last_request_json().expect("request body");
    assert!(request.get("provider").is_none());
    assert!(request["messages"][1].get("content").is_none());
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_message_between_tool_and_assistant_accepted() {

    let scenario = vec![
        SseChunk::text("I will now use the skill instructions to check your code..."),
        SseChunk::finish("stop", Some(mock_server::usage(50, 30))),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let messages = vec![

        Message::system("[IDENTITY]\nYou are QAQ-Harness, an AI coding assistant."),
        Message::system("Available skills:\nS1: unsafe-checker — Use for unsafe Rust code review"),

        Message::user("Use S1 to check my unsafe code"),
        Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![ContentPart::tool_use("call_skill_1", "skills", json!({"action": "activate", "name": "unsafe-checker"}))],
},

        Message::tool(
            "call_skill_1",
            "[OK] skill 'unsafe-checker' activated",
            true,
        ),

        Message::system(concat!(
            "[QAQH_SKILL_V1]\nname: unsafe-checker\n",
            "--- instructions ---\n",
            "# Unsafe Rust Checker\n",
            "## When Unsafe is Valid\n",
            "- FFI: Calling C functions\n",
            "- Low-level abstractions\n",
        )),

    ];

    let events = collect_events(&provider, messages, None).await;

    let req_json = mock.last_request_json().expect("should have request body");
    let msgs = req_json["messages"]
        .as_array()
        .expect("should have messages");

    assert_eq!(
        msgs[0]["role"], "system",
        "first message should be [IDENTITY]"
    );
    assert_eq!(msgs[1]["role"], "system", "second should be catalog");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[3]["role"], "assistant");
    assert!(
        msgs[3]["tool_calls"].is_array(),
        "assistant should have tool_calls"
    );
    assert_eq!(msgs[4]["role"], "tool", "tool result follows assistant");

    let tool_content = msgs[4]["content"].as_str().unwrap_or_default();
    assert!(
        tool_content.contains("[OK] skill 'unsafe-checker' activated"),
        "tool content mismatch: {tool_content}"
    );
    assert_eq!(
        msgs[5]["role"], "system",
        "SYSTEM message follows tool result ← critical"
    );
    assert!(
        msgs[5]["content"]
            .as_str()
            .unwrap_or("")
            .contains("[QAQH_SKILL_V1]"),
        "system message should contain skill body"
    );

    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, StreamEvent::ContentDelta(_))),
        "should have text response from assistant"
    );
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_between_tool_and_user_accepted() {

    let scenario = vec![
        SseChunk::text("Continuing..."),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let messages = vec![
        Message::system("[IDENTITY]"),
        Message::user("activate skill"),
        Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![ContentPart::tool_use("call_s1", "skills", json!({"action": "activate", "name": "test-skill"}))],
},
        Message::tool("call_s1", "OK", true),

        Message::system("[QAQH_SKILL_V1]\nname: test-skill\n--- instructions ---\nBody here."),

        Message::user("now use the skill"),
    ];

    let events = collect_events(&provider, messages, None).await;

    let req_json = mock.last_request_json().expect("should have request body");
    let msgs = req_json["messages"]
        .as_array()
        .expect("should have messages");

    assert_eq!(msgs[3]["role"], "tool", "tool result at index 3");
    assert_eq!(
        msgs[4]["role"], "system",
        "injected skill body at index 4 ← between tool and user"
    );
    assert_eq!(msgs[5]["role"], "user", "next user message at index 5");

    assert!(
        events
            .iter()
            .any(|ev| matches!(ev, StreamEvent::ContentDelta(_)))
    );
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_message_between_tool_and_assistant_model_acknowledges() {

    let scenario = vec![

        SseChunk::text("Per the unsafe-checker rules, unsaf"),
        SseChunk::text(
            "e is only valid for FFI. Your code uses it for convenience — this is an anti-pattern.",
        ),
        SseChunk::finish("stop", Some(mock_server::usage(80, 40))),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let messages = vec![
        Message::system("[IDENTITY]"),
        Message::system("S1: unsafe-checker — Use for unsafe code review"),
        Message::user("Check my code: unsafe { *ptr }"),
        Message {
            msg_id: None,
            role: Role::Assistant,
            name: None,
    parts: vec![ContentPart::tool_use("call_sk1", "skills", json!({"action": "activate", "name": "unsafe-checker"}))],
},
        Message::tool("call_sk1", "[OK] skill 'unsafe-checker' activated", true),

        Message::system(concat!(
            "[QAQH_SKILL_V1]\nname: unsafe-checker\n",
            "--- instructions ---\n",
            "## When Unsafe is Valid\n",
            "- FFI: Calling C functions\n",
            "- Low-level abstractions like Vec, Arc\n",
            "## NOT Valid\n",
            "- Escaping borrow checker without understanding why\n",
        )),
    ];

    let events = collect_events(&provider, messages, None).await;

    let all_text: String = events.iter().filter_map(event_text).collect();
    assert!(
        all_text.contains("unsafe-checker") || all_text.contains("FFI"),
        "assistant should reference skill content: got '{}'",
        all_text
    );

    let req_json = mock.last_request_json().expect("should have request body");
    let msgs = req_json["messages"].as_array().expect("messages array");
    assert_eq!(msgs[4]["role"], "tool", "tool result");
    assert_eq!(
        msgs[5]["role"], "system",
        "system message follows tool ← critical position"
    );
    assert!(
        msgs[5]["content"]
            .as_str()
            .unwrap_or("")
            .contains("[QAQH_SKILL_V1]"),
        "system msg should carry skill body"
    );
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dsml_looking_content_stays_plain_text() {

    let text = r#"Let me read that file.

<|DSML|tool_calls>
<|DSML|invoke name="read">
<|DSML|parameter name="path" string="true">/tmp/test.txt
</|DSML|parameter>
</|DSML|invoke>
</|DSML|tool_calls>"#;

    let scenario = vec![
        SseChunk::text(text),
        SseChunk::finish("stop", Some(mock_server::usage(5, 10))),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);
    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("read /tmp/test.txt")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok(), "chat_stream should succeed");

    let done_msg = events.iter().find_map(event_done);
    let msg = done_msg.expect("should have Done event");
    let tool_blocks: Vec<&ContentPart> = msg
        .parts
        .iter()
        .filter(|b| matches!(b, ContentPart::ToolCall(qaqh_llm::ToolCall { .. })))
        .collect();
    assert!(
        tool_blocks.is_empty(),
        "DSML-looking text must NOT be extracted into ToolUse"
    );
    let text_blocks: Vec<&ContentPart> = msg
        .parts
        .iter()
        .filter(|b| matches!(b, ContentPart::Text { .. }))
        .collect();
    assert!(
        !text_blocks.is_empty()
            && text_blocks.iter().any(|b| match b {
                ContentPart::Text { text, .. } => text.contains("DSML|invoke"),
                _ => false,
            }),
        "DSML text must survive verbatim in the content"
    );
}

fn make_responses_provider(mock: &MockServer) -> ProviderConfig {
    ProviderConfig::responses(
        &mock.base_url(),
        "sk-test-key",
        "test-model",
        None,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn endpoint_retry_spec_drives_actual_retry_behavior() {
    let mock = MockServer::new_sequential(vec![
        vec![mock_server::SseChunk::error(429, "rate limited")],
        vec![
            mock_server::SseChunk::text("after retry"),
            mock_server::SseChunk::finish("stop", None),
            mock_server::SseChunk::done(),
        ],
    ]);
    let provider = ProviderConfig::chat(
        &mock.base_url(),
        "sk-test-key",
        "test-model",
        None,
        None,
        Default::default(),
        Default::default(),
        false,
        None,
    )

    .with_retry(Some(qaqh_config_schema::provider::RetrySpec {
        max_retries: 5,
        base_delay_secs: 0,
        max_delay_secs: 0,
        idle_timeout_secs: 0,
    }));
    assert!(provider.retry.is_some(), "retry spec must be carried");

    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok(), "retry after 429 should succeed: {result:?}");
    assert_eq!(
        mock.request_count.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "should have made exactly 2 requests (initial + 1 retry)"
    );
    let done = events
        .iter()
        .any(|ev| matches!(ev, StreamEvent::Done { .. }));
    assert!(done);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn huge_retry_after_header_aborts_fast() {
    use std::time::{Duration, Instant};

    let mock = MockServer::new_sequential(vec![
        vec![mock_server::SseChunk::error_with_headers(
            429,
            "rate limited",
            vec![("retry-after", "999999".to_string())],
        )],
        vec![
            mock_server::SseChunk::text("after capped retry"),
            mock_server::SseChunk::finish("stop", None),
            mock_server::SseChunk::done(),
        ],
    ]);

    let provider = make_provider(&mock).with_retry(Some(qaqh_config_schema::provider::RetrySpec {
        max_retries: 5,
        base_delay_secs: 1,
        max_delay_secs: 1,
        idle_timeout_secs: 0,
    }));

    let mut events: Vec<StreamEvent> = Vec::new();
    let start = Instant::now();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    let elapsed = start.elapsed();

    assert!(
        result.is_err(),
        "retry-after 远超信任上限应快速失败而不是挂起: {result:?}"
    );
    let err = result.unwrap_err().to_string();
    assert!(err.contains("429"), "错误应携带状态码: {err}");
    assert_eq!(
        mock.request_count.load(Ordering::SeqCst),
        1,
        "放弃后不得重发请求"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "回合被挂起过久：{elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_policy_from_spec_falls_back_to_defaults_on_zero_fields() {
    use std::time::Duration;
    let none = RetryPolicy::from_spec(None);
    assert_eq!(none, RetryPolicy::default());
    let zeros = RetryPolicy::from_spec(Some(&qaqh_config_schema::provider::RetrySpec {
        max_retries: 0,
        base_delay_secs: 0,
        max_delay_secs: 0,
        idle_timeout_secs: 0,
    }));
    assert_eq!(zeros.max_retries, 5);
    assert_eq!(zeros.base_delay, Duration::from_secs(1));
    assert_eq!(zeros.max_delay, Duration::from_secs(30));
    assert_eq!(zeros.idle_timeout, Duration::from_secs(300));
    let custom = RetryPolicy::from_spec(Some(&qaqh_config_schema::provider::RetrySpec {
        max_retries: 8,
        base_delay_secs: 2,
        max_delay_secs: 60,
        idle_timeout_secs: 600,
    }));
    assert_eq!(custom.max_retries, 8);
    assert_eq!(custom.base_delay, Duration::from_secs(2));
    assert_eq!(custom.max_delay, Duration::from_secs(60));
    assert_eq!(custom.idle_timeout, Duration::from_secs(600));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_summary_delta_keeps_kind_all_the_way_to_the_done_block() {
    let mock = MockServer::new(vec![
        mock_server::SseChunk::Raw(
            "event: response.reasoning_summary_text.delta\ndata: {\"type\":\"response.reasoning_summary_text.delta\",\"item_id\":\"rs_1\",\"output_index\":0,\"summary_index\":0,\"delta\":\"先查资料。\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":1,\"content_index\":0,\"delta\":\"答案是 42\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"m1\",\"type\":\"message\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"答案是 42\",\"annotations\":[]}]}}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":10,\"output_tokens\":3,\"total_tokens\":13}}}\n\n".into()
        ),
        mock_server::SseChunk::done(),
    ]);
    let provider = make_responses_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("hi")], None).await;

    let deltas: Vec<(qaqh_llm::model::ReasoningKind, &str)> = events
        .iter()
        .filter_map(|ev| {
            if let StreamEvent::ReasoningDelta { kind, text } = ev {
                Some((*kind, text.as_str()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        deltas,
        vec![(qaqh_llm::model::ReasoningKind::Summary, "先查资料。")],
        "摘要帧必须以 Summary 类别出现"
    );

    let done = events.iter().find_map(event_done).expect("Done 事件");
    let reasoning: Vec<(qaqh_llm::model::ReasoningKind, &str)> = done
        .parts
        .iter()
        .filter_map(|b| match b {
            ContentPart::Reasoning(reasoning) => {
                Some((reasoning.kind, reasoning.display_text().unwrap_or("")))
            }
            _ => None,
        })
        .collect();
    assert!(!reasoning.is_empty(), "摘要必须落成 reasoning 块：{done:?}");
    assert!(
        reasoning
            .iter()
            .all(|(kind, _)| *kind == qaqh_llm::model::ReasoningKind::Summary),
        "落盘块的类别必须是 Summary，否则 UI 会把摘要当完整思考：{reasoning:?}"
    );
    assert!(
        reasoning.iter().any(|(_, text)| *text == "先查资料。"),
        "摘要原文必须落盘：{reasoning:?}"
    );
}

fn responses_sse_scenario() -> Vec<mock_server::SseChunk> {
    vec![

        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Hello\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"content_index\":0,\"delta\":\" world\"}\n\n".into()
        ),

        mock_server::SseChunk::Raw(
            "event: response.reasoning_text.delta\ndata: {\"type\":\"response.reasoning_text.delta\",\"item_id\":\"r1\",\"output_index\":0,\"content_index\":0,\"delta\":\"thinking...\"}\n\n".into()
        ),

        mock_server::SseChunk::Raw(
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"m1\",\"type\":\"message\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"Hello world\",\"annotations\":[]}]}}\n\n".into()
        ),

        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":10,\"output_tokens\":3,\"output_tokens_details\":{\"reasoning_tokens\":5},\"total_tokens\":13}}}\n\n".into()
        ),
        mock_server::SseChunk::done(),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_chat_stream_basic_text() {
    let mock = MockServer::new(responses_sse_scenario());
    let provider = make_responses_provider(&mock);

    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        Some("high".into()),
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok(), "chat_stream failed: {:?}", result);

    let texts: Vec<&str> = events
        .iter()
        .filter_map(|ev| {
            if let StreamEvent::ContentDelta(t) = ev {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(texts, vec!["Hello", " world"]);

    let reasoning: Vec<&str> = events
        .iter()
        .filter_map(|ev| {
            if let StreamEvent::ReasoningDelta { text, .. } = ev {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(reasoning, vec!["thinking..."]);

    assert_eq!(
        events.iter().find_map(event_reasoning_kind),
        Some(qaqh_llm::model::ReasoningKind::Text)
    );

    let done = events
        .iter()
        .find_map(|ev| {
            if let StreamEvent::Done { usage, .. } = ev {
                Some(usage.clone())
            } else {
                None
            }
        })
        .flatten();
    assert!(done.is_some(), "should have Done event");
    let usage = done.unwrap();
    assert_eq!(usage.prompt_tokens, 10);
    assert_eq!(usage.completion_tokens, 3);
    assert_eq!(usage.reasoning_tokens, 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_stream_without_terminal_event_is_a_failure_not_a_salvaged_done() {
    let mock = MockServer::new(vec![mock_server::SseChunk::Raw(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"delta\":\"partial\"}\n\n".into(),
    )]);
    let provider = make_responses_provider(&mock);
    let mut events: Vec<StreamEvent> = Vec::new();

    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        Some("high".into()),
        None,
        None,
        &mut |event| events.push(event),
    ).await;

    let error = result.expect_err("mid-stream cut must fail, not fabricate a terminal");
    assert!(
        error.to_string().contains("upstream closed stream"),
        "failure must carry the real cause: {error}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Done { .. })),
        "no fabricated Done for an interrupted stream"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::ContentDelta(t) if t == "partial")),
        "partial output must be preserved"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_tool_progress_precedes_later_output_and_never_replays_arguments() {
    use mock_server::SseChunk;
    let chunks = [
        "{\"file_path\":\"large.txt\",\"content\":\"第一行\\n",
        "第二行\\n",
        "第三行\"}",
    ];
    let args = chunks.concat();
    let item = json!({
        "type": "function_call", "id": "fc_write", "call_id": "call_write",
        "name": "write", "arguments": args, "status": "completed"
    });
    let mut scenario = vec![SseChunk::Data(json!({
        "type":"response.output_item.added", "output_index":0,
        "item":{"type":"function_call", "id":"fc_write", "call_id":"call_write",
            "name":"write", "arguments":"", "status":"in_progress"}
    }))];
    for (index, chunk) in chunks.iter().enumerate() {
        scenario.push(SseChunk::Data(json!({
            "type":"response.function_call_arguments.delta", "output_index":0,
            "item_id":"fc_write", "delta":chunk
        })));

        scenario.push(SseChunk::Data(json!({
            "type":"response.output_text.delta", "output_index":1,
            "item_id":"msg_1", "content_index":0, "delta":format!("marker-{index}")
        })));
    }
    scenario.extend([
        SseChunk::Data(json!({"type":"response.output_item.done", "output_index":0, "item":item})),
        SseChunk::Data(json!({"type":"response.completed", "response":{
            "id":"resp_write", "status":"completed", "output":[item]
        }})),
    ]);
    let mock = MockServer::new(scenario);
    let events = collect_events(
        &make_responses_provider(&mock),
        vec![Message::user("write")],
        None,
    ).await;
    let mut received = String::new();
    let mut markers = 0;
    let mut opened = false;
    for event in &events {
        match event {
            StreamEvent::ToolCallProgress {
                id,
                name,
                args_chunk,
                ..
            } => {
                assert_eq!(id, "call_write", "item id must not become the timeline key");
                assert_eq!(name, "write");
                opened = true;
                received.push_str(args_chunk);
            }
            StreamEvent::ContentDelta(text) if text.starts_with("marker-") => {
                assert!(opened, "tool card must open before later model output");
                assert_eq!(received, chunks[..=markers].concat());
                markers += 1;
            }
            _ => {}
        }
    }
    assert_eq!(markers, chunks.len());
    assert_eq!(
        received, args,
        "cumulative/Done frames must not duplicate deltas"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_added_without_argument_deltas_still_delivers_terminal_arguments() {
    use mock_server::SseChunk;
    let item = json!({
        "type":"function_call", "id":"fc_no_delta", "call_id":"call_no_delta",
        "name":"write", "arguments":"{\"path\":\"a.txt\",\"content\":\"hello\"}",
        "status":"completed"
    });
    let mock = MockServer::new(vec![
        SseChunk::Data(json!({
            "type":"response.output_item.added", "output_index":2,
            "item":{"type":"function_call", "id":"fc_no_delta", "call_id":"call_no_delta",
                "name":"write", "arguments":"", "status":"in_progress"}
        })),
        SseChunk::Data(json!({"type":"response.output_item.done","output_index":2,"item":item})),
        SseChunk::Data(json!({"type":"response.completed","response":{
            "id":"resp_no_delta","status":"completed","output":[item]
        }})),
    ]);
    let events = collect_events(
        &make_responses_provider(&mock),
        vec![Message::user("write")],
        None,
    ).await;
    let args: String = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallProgress { id, args_chunk, .. } if id == "call_no_delta" => {
                Some(args_chunk.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&args).expect("terminal arguments"),
        json!({"path":"a.txt", "content":"hello"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_chat_stream_with_tool_calls() {
    let scenario = vec![
        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"content_index\":0,\"delta\":\"Let me check\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc1\",\"output_index\":1,\"delta\":\"{\\\"path\\\":\\\"\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc1\",\"output_index\":1,\"delta\":\"/x.txt\\\"}\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"fc1\",\"type\":\"function_call\",\"call_id\":\"call_abc\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"/x.txt\\\"}\",\"status\":\"completed\"}}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"status\":\"completed\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":5,\"output_tokens\":10,\"total_tokens\":15}}}\n\n".into()
        ),
        mock_server::SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    let provider = make_responses_provider(&mock);

    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("read /x.txt")],
        None,
        None,
        4096,
        Some("high".into()),
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok());

    let tool_events: Vec<_> = events
        .iter()
        .filter_map(|ev| {
            if let StreamEvent::ToolCallProgress {
                name, args_chunk, ..
            } = ev
            {
                Some((name.clone(), args_chunk.clone()))
            } else {
                None
            }
        })
        .collect();
    assert!(!tool_events.is_empty(), "should have tool call events");
    assert_eq!(tool_events[0].0, "read");
    assert_eq!(tool_events[0].1, "{\"path\":\"/x.txt\"}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_completed_output_missing_function_call_is_backfilled_from_stream() {
    let scenario = vec![
        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"我先看看\"}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"status\":\"in_progress\",\"call_id\":\"call_x\",\"name\":\"read\",\"arguments\":\"\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"output_index\":1,\"delta\":\"{\\\"path\\\":\\\"/x.txt\\\"}\"}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"id\":\"fc_1\",\"type\":\"function_call\",\"status\":\"completed\",\"call_id\":\"call_x\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"/x.txt\\\"}\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_gap\",\"status\":\"completed\",\"model\":\"test-model\",\"output\":[{\"id\":\"msg_1\",\"type\":\"message\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"我先看看\",\"annotations\":[]}]}],\"usage\":{\"input_tokens\":5,\"output_tokens\":10,\"total_tokens\":15}}}\n\n".into(),
        ),
        mock_server::SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    let provider = make_responses_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("read /x.txt")], None).await;

    let done = events.iter().find_map(event_done).expect("Done emitted");
    let tool_uses: Vec<(String, String, serde_json::Value)> = done
        .parts
        .iter()
        .filter_map(|block| match block {
            ContentPart::ToolCall(qaqh_llm::ToolCall {
                id,
                name,
                arguments: input,
                ..
            }) => Some((
                id.clone().unwrap_or_default(),
                name.clone(),
                input.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_uses,
        vec![(
            "call_x".to_string(),
            "read".to_string(),
            json!({"path": "/x.txt"})
        )],
        "终态漏掉的 function_call 必须按流补齐，且只补一次: {:?}",
        done.parts
    );
    assert!(
        done.parts
            .iter()
            .any(|b| matches!(b, ContentPart::Text { text, .. } if text == "我先看看")),
        "正文不受影响: {:?}",
        done.parts
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_search_alias_is_wire_only_with_web_search_enabled() {
    let scenario = vec![
        mock_server::SseChunk::Raw(
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"fc1\",\"type\":\"function_call\",\"call_id\":\"call_search\",\"name\":\"qaqh_search\",\"arguments\":\"{\\\"query\\\":\\\"needle\\\"}\",\"status\":\"completed\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_search\",\"status\":\"completed\",\"model\":\"test-model\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2,\"total_tokens\":7}}}\n\n".into(),
        ),
        mock_server::SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let mut provider = make_responses_provider(&mock);
    provider.responses_compat.search_function_alias = Some("qaqh_search".into());
    let tools = vec![ToolDef {
        call_type: "function".into(),
        function: ToolFunction {
            name: "search".into(),
            description: "search workspace files".into(),
            parameters: json!({"type": "object"}),
        },
    }];

    let mut events = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("find needle")],
        Some(tools),
        None,
        4096,
        None,
        None,
        None,
        &mut |event| events.push(event),
    ).await;
    assert!(result.is_ok(), "chat_stream failed: {result:?}");

    let request = mock.last_request_json().expect("request body must be JSON");
    let request_tools = request["tools"].as_array().expect("tools must be an array");
    assert!(
        request_tools
            .iter()
            .any(|tool| { tool["type"] == "function" && tool["name"] == "qaqh_search" })
    );
    assert!(
        request_tools
            .iter()
            .any(|tool| tool["type"] == "web_search")
    );
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::ToolCallProgress { name, .. } if name == "search"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::Done { raw_message, .. }
            if raw_message.parts.iter().any(|block|
                matches!(block, ContentPart::ToolCall(qaqh_llm::ToolCall { name, .. }) if name == "search"))
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_chat_stream_http_error_retries() {
    let scenario1 = vec![mock_server::SseChunk::HttpError(
        503,
        json!({"error": {"message": "overloaded"}}),
    )];

    let scenario2 = vec![
        mock_server::SseChunk::Raw(
            "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"m1\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\n\n".into()
        ),
        mock_server::SseChunk::Raw(
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r\",\"status\":\"completed\",\"model\":\"m\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n".into()
        ),
        mock_server::SseChunk::done(),
    ];

    let mock = MockServer::new_sequential(vec![scenario1, scenario2]);
    let provider = make_responses_provider(&mock);

    let mut events: Vec<StreamEvent> = Vec::new();
    let result = qaqh_llm::chat_stream(
        &provider,
        vec![Message::user("hi")],
        None,
        None,
        4096,
        None,
        None,
        None,
        &mut |ev| events.push(ev),
    ).await;
    assert!(result.is_ok(), "should succeed after retry: {:?}", result);
    assert_eq!(
        mock.request_count.load(Ordering::SeqCst),
        2,
        "should have retried once"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_result_image_ref_is_lowered_to_data_uri() {

    let tmp = std::env::temp_dir().join(format!("qaqh-gate-img-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);

    unsafe { std::env::set_var("QAQH_DATA_DIR", &tmp) };

    let b64 = "aGVsbG8gcXNxai1pbWFnZQ==";
    let sha = qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image");

    let scenario = vec![
        SseChunk::text("seen"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ];
    let mock = MockServer::new(scenario);
    let provider = make_provider(&mock);

    let messages = vec![Message {
        msg_id: None,
        role: Role::Tool,
        name: None,
    parts: vec![
            ContentPart::ToolResult {
                tool_use_id: "call-1".to_string(),
                name: None,
                result: ToolOutputPayload::ok("image attached"),
            },
            ContentPart::ImageRef {
                sha256: sha,
                mime_type: "image/png".to_string(),
                bytes_len: b64.len(),
            },
        ],
}];

    let _events = collect_events(&provider, messages, None).await;

    let body = mock
        .last_request_body
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .expect("request body captured");
    assert!(
        body.contains(&format!("data:image/png;base64,{b64}")),
        "ImageRef must be materialized to a data URI on the wire"
    );

    unsafe { std::env::remove_var("QAQH_DATA_DIR") };
    let _ = std::fs::remove_dir_all(&tmp);
    }

fn make_anthropic_provider(mock: &MockServer) -> ProviderConfig {
    ProviderConfig::messages(
        &mock.base_url(),
        "sk-test-key",
        "test-model",
        Some("/v1/messages".to_string()),
    )
}

fn anthropic_sse_scenario() -> Vec<mock_server::SseChunk> {
    vec![
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"test-model\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw("data: {\"type\":\"message_stop\"}\n\n".into()),
        mock_server::SseChunk::done(),
    ]
}

fn anthropic_usage_scenario(input_tokens: u32, cache_read: u32) -> Vec<mock_server::SseChunk> {
    vec![
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_u\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"test-model\",\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            format!(
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"end_turn\"}},\"usage\":{{\"input_tokens\":{input_tokens},\"output_tokens\":4,\"cache_read_input_tokens\":{cache_read}}}}}\n\n"
            ),
        ),
        mock_server::SseChunk::Raw("data: {\"type\":\"message_stop\"}\n\n".into()),
        mock_server::SseChunk::done(),
    ]
}

fn anthropic_usage_from(events: &[StreamEvent]) -> qaqh_config_schema::provider::ProviderUsage {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            StreamEvent::UsageUpdate(usage) => Some(usage.clone()),
            StreamEvent::Done { usage, .. } => usage.clone(),
            _ => None,
        })
        .expect("usage emitted")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_inclusive_usage_does_not_double_count_the_cached_prefix() {
    let mock = MockServer::new(anthropic_usage_scenario(6_835, 6_144));
    let mut provider = make_anthropic_provider(&mock);
    provider.cache_usage_semantics = qaqh_config_schema::provider::CacheUsageSemantics::Inclusive;

    let events = collect_events_with_effort(&provider, vec![Message::user("Hi")], None, None).await;
    let usage = anthropic_usage_from(&events);

    assert_eq!(usage.prompt_tokens, 6_835, "总输入不叠加命中量");
    assert_eq!(usage.prompt_cache_hit_tokens, 6_144, "命中数两种口径一致");
    assert_eq!(usage.prompt_cache_miss_tokens, 691);
    assert_eq!(usage.completion_tokens, 4);
    assert_eq!(usage.cache_usage_reported, Some(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_usage_semantics_auto_latches_on_the_second_agreeing_sample() {
    async fn run(mock: &MockServer, session: &str) -> qaqh_config_schema::provider::ProviderUsage {
        let provider = make_anthropic_provider(mock);
        let mut events = Vec::new();
        let result = qaqh_llm::chat_stream(
            &provider,
            vec![Message::user("Hi")],
            None,
            None,
            4096,

            None,
            Some(session.to_string()),
            None,
            &mut |event| events.push(event),
        ).await;
        assert!(result.is_ok(), "chat_stream failed: {result:?}");
        anthropic_usage_from(&events)
    }

    let session = "itest-auto-cache-semantics";
    let first = run(
        &MockServer::new(anthropic_usage_scenario(6_835, 6_144)),
        session,
    )
    .await;
    assert_eq!(
        first.prompt_tokens,
        6_835 + 6_144,
        "第一个样本只登记待确认信号，先按协议契约的 exclusive 读"
    );

    let second = run(
        &MockServer::new(anthropic_usage_scenario(7_100, 6_600)),
        session,
    )
    .await;
    assert_eq!(second.prompt_tokens, 7_100, "第二个一致样本锁定 inclusive");
    assert_eq!(second.prompt_cache_hit_tokens, 6_600);
    assert_eq!(second.prompt_cache_miss_tokens, 500);
}

fn anthropic_tool_use_scenario() -> Vec<mock_server::SseChunk> {
    vec![
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_tu\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"test-model\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"我先了解一下项目结构。\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_9f3d\",\"name\":\"list_dir\",\"input\":{}}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\": \"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"/tmp\\\"}\"}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n".into(),
        ),
        mock_server::SseChunk::Raw(
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":9}}\n\n".into(),
        ),
        mock_server::SseChunk::Raw("data: {\"type\":\"message_stop\"}\n\n".into()),
        mock_server::SseChunk::done(),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_tool_call_keeps_block_start_identity() {
    let mock = MockServer::new(anthropic_tool_use_scenario());
    let provider = make_anthropic_provider(&mock);
    let events = collect_events_with_effort(&provider, vec![Message::user("list /tmp")], None, None).await;

    let frames: Vec<(String, String, String)> = events
        .iter()
        .filter_map(|ev| match ev {
            StreamEvent::ToolCallProgress {
                id,
                name,
                args_chunk,
                ..
            } => Some((id.clone(), name.clone(), args_chunk.clone())),
            _ => None,
        })
        .collect();
    assert!(
        !frames.is_empty(),
        "tool_use 必须产生进度帧，got: {frames:?}"
    );
    for (id, name, _) in &frames {
        assert_eq!(id, "call_9f3d", "每一帧都要带上块起始的 call id");
        assert_eq!(name, "list_dir", "每一帧都要带上块起始的函数名");
    }
    let joined: String = frames.iter().map(|(_, _, chunk)| chunk.as_str()).collect();
    assert_eq!(
        joined, "{\"path\": \"/tmp\"}",
        "参数按帧拼接必须等于上游累计串（不得重发或漏发）"
    );

    let done = events.iter().find_map(event_done).expect("Done emitted");
    let tool_use = done
        .parts
        .iter()
        .find_map(|block| match block {
            ContentPart::ToolCall(qaqh_llm::ToolCall {
                id,
                name,
                arguments: input,
                ..
            }) => Some((id.as_deref().unwrap_or(""), name.as_str(), input)),
            _ => None,
        })
        .expect("Done 里必须带回 tool_use 块");
    assert_eq!(tool_use.0, "call_9f3d");
    assert_eq!(tool_use.1, "list_dir");
    assert_eq!(tool_use.2, &json!({"path": "/tmp"}));
    assert!(
        done.parts
            .iter()
            .any(|b| matches!(b, ContentPart::Text { text, .. } if text == "我先了解一下项目结构。")),
        "正文与工具调用共存时两者都得留下: {:?}",
        done.parts
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_user_message_with_only_ignored_blocks_is_not_sent_as_empty_text() {
    let mock = MockServer::new(anthropic_sse_scenario());
    let provider = make_anthropic_provider(&mock);

    let messages = vec![
        Message {
            msg_id: None,
            role: Role::User,
            name: None,
    parts: vec![
                ContentPart::text(""),
                ContentPart::ServerItem(qaqh_llm::ServerItem::responses(json!({"type": "message"}))),
            ],
},
        Message::user("hello"),
    ];

    let _events = collect_events_with_effort(&provider, messages, None, None).await;

    let body = mock
        .last_request_body
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .expect("request body captured");
    let sent: serde_json::Value = serde_json::from_str(&body).expect("valid request json");
    let msgs = sent["messages"].as_array().expect("messages array");

    for m in msgs {
        for block in m["content"].as_array().expect("content array") {
            assert_ne!(
                block["text"].as_str(),
                Some(""),
                "empty text block must never reach the Anthropic endpoint: {body}"
            );
        }
    }

    let user_texts: Vec<&str> = msgs
        .iter()
        .filter(|m| m["role"] == "user")
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter_map(|b| b["text"].as_str().map(|s| s.to_string()))
        .map(|s| Box::leak(s.into_boxed_str()) as &str)
        .collect();
    assert_eq!(
        user_texts,
        vec!["hello"],
        "ignored-only user message must be dropped: {body}"
    );
        }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_user_message_with_image_placeholder_is_kept() {
    let mock = MockServer::new(anthropic_sse_scenario());
    let provider = make_anthropic_provider(&mock);

    let messages = vec![Message {
        msg_id: None,
        role: Role::User,
        name: None,
    parts: vec![
            ContentPart::text(""),
            ContentPart::image("image/png", "aGVsbG8="),
        ],
}];

    let _events = collect_events_with_effort(&provider, messages, None, None).await;

    let body = mock
        .last_request_body
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .expect("request body captured");
    let sent: serde_json::Value = serde_json::from_str(&body).expect("valid request json");
    let msgs = sent["messages"].as_array().expect("messages array");
    assert_eq!(
        msgs.len(),
        1,
        "user message with image must be kept: {body}"
    );
    let texts: Vec<&str> = msgs[0]["content"]
        .as_array()
        .expect("content array")
        .iter()
        .filter_map(|b| b["text"].as_str())
        .collect();
    assert_eq!(texts.len(), 1, "image placeholder text expected: {body}");
    assert!(
        texts[0].contains("read_image"),
        "placeholder must keep read_image hint: {body}"
    );
    }

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_empty_input_is_noop_success() {
    let mock = MockServer::new(vec![SseChunk::text("must not be requested")]);
    let provider = make_responses_provider(&mock);

    let events = {
        let mut events: Vec<StreamEvent> = Vec::new();
        let result = qaqh_llm::chat_stream(
            &provider,
            vec![],
            None,
            None,
            4096,
            None,
            None,
            None,
            &mut |ev| events.push(ev),
        )
        .await;
        assert!(result.is_ok(), "空输入必须本地短路成功: {result:?}");
        events
    };

    assert_eq!(
        mock.request_count.load(Ordering::SeqCst),
        0,
        "不得向 responses 端点发出 input: [] 请求"
    );
    let done = events
        .iter()
        .find_map(event_done)
        .expect("空输入短路也必须发 Done 收口");
    assert!(done.parts.is_empty(), "短路 Done 不应携带内容");
}

fn make_gemini_provider(mock: &MockServer) -> ProviderConfig {
    ProviderConfig::gemini(&mock.base_url(), "sk-test-key", "gemini-3-flash", None)
}

fn gemini_sse_scenario() -> Vec<SseChunk> {
    vec![
        SseChunk::Data(json!({
            "candidates": [{"content": {"parts": [{"text": "想", "thought": true}]}}]
        })),
        SseChunk::Data(json!({
            "candidates": [{"content": {"parts": [
                {"text": "你好"},
                {"functionCall": {"name": "exec", "args": {"cmd": "ls"}}}
            ]}}],
            "usageMetadata": {
                "promptTokenCount": 10,
                "candidatesTokenCount": 3,
                "cachedContentTokenCount": 4,
                "thoughtsTokenCount": 2
            }
        })),
        SseChunk::Data(json!({
            "candidates": [{"content": {"parts": []}, "finishReason": "STOP"}]
        })),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gemini_stream_uses_model_path_key_query_and_alt_sse() {
    let mock = MockServer::new(gemini_sse_scenario());
    let provider = make_gemini_provider(&mock);
    let _ = collect_events(&provider, vec![Message::user("hi")], None).await;

    let url = mock.last_request_url().expect("url captured");
    assert!(
        url.starts_with("/models/gemini-3-flash:streamGenerateContent"),
        "model-scoped streaming path expected, got: {url}"
    );
    assert!(
        url.contains("key=sk-test-key"),
        "Gemini authenticates via the key query parameter: {url}"
    );
    assert!(url.contains("alt=sse"), "streaming needs alt=sse: {url}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gemini_stream_projects_thought_text_tool_call_and_usage() {
    let mock = MockServer::new(gemini_sse_scenario());
    let provider = make_gemini_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("hi")], None).await;

    let texts: Vec<&str> = events.iter().filter_map(event_text).collect();
    assert_eq!(texts, vec!["你好"], "text parts become content deltas");

    let reasoning: Vec<&str> = events.iter().filter_map(event_reasoning).collect();
    assert_eq!(
        reasoning,
        vec!["想"],
        "thought parts become reasoning deltas"
    );

    let progress_id = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::ToolCallProgress { id, name, .. } if name == "exec" => Some(id.clone()),
            _ => None,
        })
        .expect("tool call progress emitted");
    assert!(
        progress_id.starts_with("toolu_"),
        "synthesized id expected, got: {progress_id}"
    );

    let done = events.iter().find_map(event_done).expect("Done emitted");
    let tool_use = done
        .parts
        .iter()
        .find_map(|block| match block {
            ContentPart::ToolCall(qaqh_llm::ToolCall {
                id,
                name,
                arguments: input,
                ..
            }) => Some((id.as_deref().unwrap_or(""), name.as_str(), input)),
            _ => None,
        })
        .expect("tool use block in Done");
    assert_eq!(tool_use.0, progress_id, "progress and Done must agree");
    assert_eq!(tool_use.1, "exec");
    assert_eq!(tool_use.2, &json!({"cmd": "ls"}));
    assert!(
        matches!(done.parts.first(), Some(ContentPart::Reasoning(_))),
        "reasoning block must lead the assistant message: {:?}",
        done.parts
    );

    let usage = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::UsageUpdate(u) => Some(u.clone()),
            _ => None,
        })
        .expect("usage emitted");
    assert_eq!(usage.prompt_tokens, 10);
    assert_eq!(usage.completion_tokens, 3);

    assert_eq!(usage.prompt_cache_hit_tokens, 4);
    assert_eq!(usage.prompt_cache_miss_tokens, 6);
    assert_eq!(usage.reasoning_tokens, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gemini_body_carries_system_instruction_and_thinking_level() {
    let mock = MockServer::new(gemini_sse_scenario());
    let provider = make_gemini_provider(&mock);
    let tools = vec![ToolDef {
        call_type: "function".into(),
        function: ToolFunction {
            name: "exec".into(),
            description: "run a command".into(),
            parameters: json!({"type": "object"}),
        },
    }];
    let _ = collect_events(
        &provider,
        vec![Message::system("be terse"), Message::user("hi")],
        Some(tools),
    ).await;

    let body = mock.last_request_json().expect("request body captured");
    assert_eq!(
        body.pointer("/systemInstruction/parts/0/text")
            .and_then(|v| v.as_str()),
        Some("be terse"),
        "instruction turns merge into systemInstruction: {body}"
    );
    assert!(
        body.pointer("/contents/0/parts/0/text").is_some(),
        "history rides `contents`: {body}"
    );
    assert_eq!(
        body.pointer("/generationConfig/thinkingConfig/thinkingLevel")
            .and_then(|v| v.as_str()),
        Some("HIGH"),
        "effort=high must map onto thinkingLevel: {body}"
    );
    assert_eq!(
        body.pointer("/generationConfig/thinkingConfig/includeThoughts")
            .and_then(|v| v.as_bool()),
        Some(true),
        "thoughts must be requested so reasoning is streamed: {body}"
    );
    assert_eq!(
        body.pointer("/tools/0/functionDeclarations/0/name")
            .and_then(|v| v.as_str()),
        Some("exec"),
        "tools become functionDeclarations: {body}"
    );

    assert!(body.get("stream").is_none(), "no stream field: {body}");
    assert!(
        body.get("stream_options").is_none(),
        "no stream_options: {body}"
    );
    assert!(body.get("do_sample").is_none(), "no do_sample: {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn siwc_plan_stream_route_carries_the_http_contract() {
    let mock = MockServer::new(responses_sse_scenario());
    let mut provider = make_responses_provider(&mock);
    provider.responses_compat.siwc_plan = true;
    provider.prompt_cache_key = Some("sess-cache-1".into());

    let events = collect_events(&provider, vec![Message::user("compact this")], None).await;
    let text: String = events.iter().filter_map(event_text).collect();
    assert_eq!(text, "Hello world");

    let request = mock.last_request_json().expect("request body");
    assert_eq!(request["stream"], json!(true), "plan 路由必须流式");
    assert_eq!(request["store"], json!(false));
    assert!(
        request.get("max_output_tokens").is_none(),
        "plan 路由禁用 max_output_tokens: {request}"
    );

    assert_eq!(
        request["prompt_cache_key"],
        json!("sess-cache-1"),
        "plan 路由必须下发 prompt_cache_key: {request}"
    );
    for field in [
        "user",
        "temperature",
        "top_p",
        "metadata",
        "truncation",
        "previous_response_id",
        "prompt_cache_retention",
        "max_tool_calls",
        "safety_identifier",
        "prompt",
        "background",
        "conversation",
    ] {
        assert!(
            request.get(field).is_none(),
            "plan 请求体不得出现 {field}: {request}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_sessions_stream_in_parallel() {
    let hang = MockServer::new(vec![
        SseChunk::delay_ms(5000),
        SseChunk::text("slow"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ]);
    let fast = MockServer::new(vec![
        SseChunk::text("quick"),
        SseChunk::finish("stop", None),
        SseChunk::done(),
    ]);
    let hang_provider = Arc::new(make_provider(&hang));
    let fast_provider = Arc::new(make_provider(&fast));
    let cancel = Arc::new(AtomicBool::new(false));

    let a = {
        let provider = hang_provider.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let mut events = Vec::new();
            let r = qaqh_llm::chat_stream(
                &provider,
                vec![Message::user("slow")],
                None,
                None,
                64,
                None,
                None,
                Some(&cancel),
                &mut |ev| events.push(ev),
            )
            .await;
            (r, events)
        })
    };

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while hang.request_count.load(Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "slow stream never reached the mock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    let b = tokio::spawn(async move {
        let start = std::time::Instant::now();
        let mut events = Vec::new();
        let r = qaqh_llm::chat_stream(
            &fast_provider,
            vec![Message::user("fast")],
            None,
            None,
            64,
            None,
            None,
            None,
            &mut |ev| events.push(ev),
        )
        .await;
        (start.elapsed(), r, events)
    });

    let (b_elapsed, b_result, b_events) = b.await.expect("fast stream task");
    eprintln!("[counter-proof] fast stream elapsed: {b_elapsed:?}");
    assert!(b_result.is_ok(), "fast stream must succeed: {b_result:?}");
    assert!(
        b_events
            .iter()
            .any(|ev| matches!(ev, StreamEvent::Done { .. })),
        "fast stream must reach Done"
    );
    assert!(
        b_elapsed < std::time::Duration::from_millis(50),
        "fast stream was blocked behind the hanging stream for {b_elapsed:?} — \
         session streams must stay independent on the host runtime"
    );

    cancel.store(true, Ordering::Release);
    let (a_result, _a_events) = a.await.expect("slow stream task");
    assert!(
        a_result.is_err(),
        "cancelled slow stream must surface as an error"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_preserves_interleaved_custom_apply_patch_and_function_call_order() {
    let sse = |event: &str, data: serde_json::Value| {
        mock_server::SseChunk::Raw(format!("event: {event}\ndata: {data}\n\n"))
    };
    let patch_1 = "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch";
    let patch_2 = "*** Begin Patch\n*** Update File: b.txt\n@@\n-x\n+y\n*** End Patch";
    let scenario = vec![
        sse(
            "response.output_item.added",
            serde_json::json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {
                    "type": "custom_tool_call",
                    "id": "ctc_1",
                    "call_id": "call_patch_1",
                    "name": "apply_patch",
                    "input": "",
                    "status": "in_progress"
                }
            }),
        ),
        sse(
            "response.custom_tool_call_input.done",
            serde_json::json!({
                "type": "response.custom_tool_call_input.done",
                "output_index": 0,
                "item_id": "ctc_1",
                "input": patch_1
            }),
        ),
        sse(
            "response.output_item.done",
            serde_json::json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": {
                    "type": "custom_tool_call",
                    "id": "ctc_1",
                    "call_id": "call_patch_1",
                    "name": "apply_patch",
                    "status": "completed"
                }
            }),
        ),
        sse(
            "response.output_item.added",
            serde_json::json!({
                "type": "response.output_item.added",
                "output_index": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_read",
                    "call_id": "call_read",
                    "name": "read",
                    "arguments": "",
                    "status": "in_progress"
                }
            }),
        ),
        sse(
            "response.function_call_arguments.delta",
            serde_json::json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 1,
                "item_id": "fc_read",
                "delta": "{\"path\":\"a.txt\"}"
            }),
        ),
        sse(
            "response.output_item.done",
            serde_json::json!({
                "type": "response.output_item.done",
                "output_index": 1,
                "item": {
                    "type": "function_call",
                    "id": "fc_read",
                    "call_id": "call_read",
                    "name": "read",
                    "arguments": "{\"path\":\"a.txt\"}",
                    "status": "completed"
                }
            }),
        ),
        sse(
            "response.output_item.added",
            serde_json::json!({
                "type": "response.output_item.added",
                "output_index": 2,
                "item": {
                    "type": "custom_tool_call",
                    "id": "ctc_2",
                    "call_id": "call_patch_2",
                    "name": "apply_patch",
                    "input": "",
                    "status": "in_progress"
                }
            }),
        ),
        sse(
            "response.custom_tool_call_input.done",
            serde_json::json!({
                "type": "response.custom_tool_call_input.done",
                "output_index": 2,
                "item_id": "ctc_2",
                "input": patch_2
            }),
        ),
        sse(
            "response.output_item.done",
            serde_json::json!({
                "type": "response.output_item.done",
                "output_index": 2,
                "item": {
                    "type": "custom_tool_call",
                    "id": "ctc_2",
                    "call_id": "call_patch_2",
                    "name": "apply_patch",
                    "status": "completed"
                }
            }),
        ),
        sse(
            "response.completed",
            serde_json::json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_interleaved",
                    "status": "completed",
                    "model": "test-model",
                    "output": [
                        {
                            "type": "custom_tool_call",
                            "id": "ctc_1",
                            "call_id": "call_patch_1",
                            "name": "apply_patch",
                            "input": patch_1,
                            "status": "completed"
                        },
                        {
                            "type": "function_call",
                            "id": "fc_read",
                            "call_id": "call_read",
                            "name": "read",
                            "arguments": "{\"path\":\"a.txt\"}",
                            "status": "completed"
                        },
                        {
                            "type": "custom_tool_call",
                            "id": "ctc_2",
                            "call_id": "call_patch_2",
                            "name": "apply_patch",
                            "input": patch_2,
                            "status": "completed"
                        }
                    ],
                    "usage": {"input_tokens": 5, "output_tokens": 10, "total_tokens": 15}
                }
            }),
        ),
        mock_server::SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    let mut provider = make_responses_provider(&mock);
    provider.responses_compat.apply_patch_freeform = true;
    let events = collect_events(
        &provider,
        vec![Message::user("patch then read then patch")],
        None,
    ).await;

    let done = events.iter().find_map(event_done).expect("Done emitted");
    let tool_uses: Vec<(String, String)> = done
        .parts
        .iter()
        .filter_map(|block| match block {
            ContentPart::ToolCall(qaqh_llm::ToolCall { id, name, .. }) => {
                Some((id.clone().unwrap_or_default(), name.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_uses,
        vec![
            ("call_patch_1".to_string(), "apply_patch".to_string()),
            ("call_read".to_string(), "read".to_string()),
            ("call_patch_2".to_string(), "apply_patch".to_string()),
        ],
        "interleaved custom_tool_call and function_call must keep original model order: {:?}",
        done.parts
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bigmodel_coding_plan_generic_chat_sse_reports_cache_hit_rate() {
    let scenario = vec![
        SseChunk::Data(json!({
            "id": "20261221_glm_1",
            "created": 1797860000,
            "object": "chat.completion.chunk",
            "model": "glm-5.3-flash",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "reasoning_content": "先想一下"}
            }]
        })),
        SseChunk::Data(json!({
            "id": "20261221_glm_1",
            "created": 1797860000,
            "object": "chat.completion.chunk",
            "model": "glm-5.3-flash",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": "你好，我是 GLM。"}
            }]
        })),
        SseChunk::Data(json!({
            "id": "20261221_glm_1",
            "created": 1797860000,
            "object": "chat.completion.chunk",
            "model": "glm-5.3-flash",
            "choices": [{
                "index": 0,
                "finish_reason": "stop",
                "delta": {"role": "assistant", "content": ""}
            }],
            "usage": {
                "prompt_tokens": 4200,
                "completion_tokens": 120,
                "total_tokens": 4320,
                "prompt_tokens_details": {"cached_tokens": 3072},
                "completion_tokens_details": {"reasoning_tokens": 42}
            }
        })),
        SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    // 模拟通配 Wire::Chat（默认 CacheTokenField::PromptCacheHitTokens）+ Coding Plan 路径前缀
    let base_url = format!("{}/api/coding/paas/v4", mock.base_url());
    let provider = ProviderConfig::chat(
        &base_url,
        "sk-glm-test",
        "glm-5.3-flash",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptCacheHitTokens,
        true,
        None,
    );

    let events = collect_events(&provider, vec![Message::user("哇，你就是glm对吧")], None).await;

    let reasoning: String = events.iter().filter_map(event_reasoning).collect();
    let text: String = events.iter().filter_map(event_text).collect();
    assert_eq!(reasoning, "先想一下");
    assert_eq!(text, "你好，我是 GLM。");

    let usage = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::UsageUpdate(u) => Some(u),
            _ => None,
        })
        .expect("final SSE chunk must emit UsageUpdate");
    assert_eq!(usage.prompt_tokens, 4200);
    assert_eq!(usage.completion_tokens, 120);
    assert_eq!(usage.prompt_cache_hit_tokens, 3072);
    assert_eq!(usage.prompt_cache_miss_tokens, 1128);
    assert_eq!(usage.cache_usage_reported, Some(true));
    assert_eq!(usage.reasoning_tokens, 42);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bigmodel_chat_contract_omits_openai_stream_options_and_clamps_ultra_effort() {
    let scenario = vec![
        SseChunk::Data(json!({
            "id": "20261221_glm_2",
            "created": 1797860001,
            "object": "chat.completion.chunk",
            "model": "glm-5.3-flash",
            "choices": [{
                "index": 0,
                "delta": {"role": "assistant", "content": "冷启动首轮"}
            }]
        })),
        SseChunk::Data(json!({
            "id": "20261221_glm_2",
            "created": 1797860001,
            "object": "chat.completion.chunk",
            "model": "glm-5.3-flash",
            "choices": [{
                "index": 0,
                "finish_reason": "stop",
                "delta": {"role": "assistant", "content": ""}
            }],
            "usage": {
                "prompt_tokens": 4200,
                "completion_tokens": 20,
                "total_tokens": 4220,
                "prompt_tokens_details": {"cached_tokens": 0},
                "completion_tokens_details": {"reasoning_tokens": 0}
            }
        })),
        SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    let base_url = format!("{}/api/coding/paas/v4", mock.base_url());
    let mut provider = ProviderConfig::chat(
        &base_url,
        "sk-glm-test",
        "glm-5.3-flash",
        None,
        None,
        qaqh_config_schema::provider::ThinkingParamMode::OpenAi,
        qaqh_config_schema::provider::CacheTokenField::PromptDetailsCached,
        true,
        None,
    );
    provider.include_stream_usage = false;
    provider.effort_allowlist = Some(vec![
        "none".into(),
        "minimal".into(),
        "low".into(),
        "medium".into(),
        "high".into(),
        "xhigh".into(),
        "max".into(),
    ]);

    let events = collect_events_with_effort(
        &provider,
        vec![Message::user("hi")],
        None,
        Some("ultra".into()),
    )
    .await;

    let body = mock.last_request_json().expect("captured request JSON");
    assert_eq!(body["model"], json!("glm-5.3-flash"));
    assert_eq!(body["thinking"], json!({"type": "enabled"}));
    assert_eq!(body["reasoning_effort"], json!("max"));
    assert!(
        body.get("stream_options").is_none(),
        "BigModel contract must omit OpenAI stream_options.include_usage: {body}"
    );

    let usage = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::UsageUpdate(u) => Some(u),
            _ => None,
        })
        .expect("UsageUpdate emitted");
    assert_eq!(usage.prompt_tokens, 4200);
    assert_eq!(usage.prompt_cache_hit_tokens, 0);
    assert_eq!(usage.prompt_cache_miss_tokens, 4200);
    assert_eq!(
        usage.cache_usage_reported,
        Some(true),
        "cached_tokens=0 on first turn must still mark cache_usage_reported=true (0% instead of —)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_sse_reports_cache_when_proxy_uses_prompt_tokens_details() {
    let sse = |event: &str, data: serde_json::Value| {
        mock_server::SseChunk::Raw(format!("event: {event}\ndata: {data}\n\n"))
    };
    let scenario = vec![
        sse(
            "response.output_text.delta",
            json!({"type": "response.output_text.delta", "delta": "ok"}),
        ),
        sse(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_proxy_cache",
                    "status": "completed",
                    "model": "test-model",
                    "output": [{
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": "ok"}]
                    }],
                    "usage": {
                        "input_tokens": 4200,
                        "output_tokens": 120,
                        "total_tokens": 4320,
                        "prompt_tokens_details": {"cached_tokens": 3072}
                    }
                }
            }),
        ),
        SseChunk::done(),
    ];

    let mock = MockServer::new(scenario);
    let provider = make_responses_provider(&mock);
    let events = collect_events(&provider, vec![Message::user("hi")], None).await;

    let usage = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::UsageUpdate(u) => Some(u),
            _ => None,
        })
        .expect("Responses completed must emit UsageUpdate");
    assert_eq!(usage.prompt_tokens, 4200);
    assert_eq!(usage.prompt_cache_hit_tokens, 3072);
    assert_eq!(usage.cache_usage_reported, Some(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_sse_reports_cache_when_proxy_uses_prompt_tokens_details() {
    let frame = |v: serde_json::Value| SseChunk::Raw(format!("data: {v}\n\n"));
    let scenario = vec![
        frame(json!({
            "type": "message_start",
            "message": {
                "id": "msg_proxy_cache",
                "type": "message",
                "role": "assistant",
                "content": [],
                "model": "test-model",
                "usage": {
                    "input_tokens": 4200,
                    "output_tokens": 0,
                    "prompt_tokens_details": {"cached_tokens": 3072}
                }
            }
        })),
        frame(json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": ""}
        })),
        frame(json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "text_delta", "text": "ok"}
        })),
        frame(json!({"type": "content_block_stop", "index": 0})),
        frame(json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 120}
        })),
        frame(json!({"type": "message_stop"})),
    ];

    let mock = MockServer::new(scenario);
    let provider = make_anthropic_provider(&mock);
    let events = collect_events_with_effort(&provider, vec![Message::user("hi")], None, None).await;

    let usage = events
        .iter()
        .find_map(|ev| match ev {
            StreamEvent::UsageUpdate(u) => Some(u),
            _ => None,
        })
        .expect("Messages stream must emit UsageUpdate");
    assert_eq!(usage.prompt_tokens, 4200);
    assert_eq!(usage.prompt_cache_hit_tokens, 3072);
    assert_eq!(usage.cache_usage_reported, Some(true));
}
