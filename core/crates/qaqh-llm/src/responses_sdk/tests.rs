use super::*;

#[test]
fn tool_progress_waits_for_call_identity_and_sends_only_new_bytes() {
    let mut state = Resps::default();
    let mut events = Vec::new();
    state
        .tools
        .insert(4, (String::new(), String::new(), "你好".into()));
    state.emit_tool_progress(4, &mut |e| events.push(e));
    assert!(events.is_empty(), "no fabricated/item-id tool keys");
    let entry = state.tools.get_mut(&4).expect("slot");
    entry.0 = "call_edit".into();
    entry.1 = "edit".into();
    state.emit_tool_progress(4, &mut |e| events.push(e));
    state.emit_tool_progress(4, &mut |e| events.push(e));
    state.tools.get_mut(&4).expect("slot").2.push_str("世界");
    state.emit_tool_progress(4, &mut |e| events.push(e));
    let chunks: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallProgress { id, args_chunk, .. } => {
                assert_eq!(id, "call_edit");
                Some(args_chunk.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(chunks, ["你好", "世界"]);
}



fn provider() -> ProviderConfig {
    ProviderConfig::responses(
        "https://example.com/v1",
        "sk-test",
        "m",
        Some("/responses".into()),
    )
}

#[test]
fn diag_replay_real_session_pairing() {
    let path = std::env::var("QAQH_DIAG_SESSION").unwrap_or_else(|_| {
            "/home/qaqtamsy/.config/qaqh/sessions/01a188e3-6d1b-7119-b2bb-a82d485416a0/messages.jsonl".into()
        });
    let Ok(raw) = std::fs::read_to_string(&path) else {
        eprintln!("skip: session file missing: {path}");
        return;
    };
    let messages: Vec<Message> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse archived message"))
        .collect();
    let p = provider();
    let projected = project_responses_messages(&messages, &p.responses_compat);
    let mut call_ids: Vec<String> = Vec::new();
    let mut output_ids: Vec<String> = Vec::new();
    for (idx, msg) in projected.iter().enumerate() {
        for part in &msg.parts {
            match part {
                ContentPart::NativeToolCall(c) => call_ids.push(format!("#{idx} native:{}", c.call_id)),
                ContentPart::ToolCall(c) => call_ids.push(format!(
                    "#{idx} derived:{}",
                    c.id.clone().unwrap_or_default()
                )),
                ContentPart::ToolResult { tool_use_id, .. } => output_ids.push(format!(
                    "#{idx} {}",
                    if tool_use_id.is_empty() {
                        "<none>".to_string()
                    } else {
                        tool_use_id.clone()
                    }
                )),
                _ => {}
            }
        }
    }
    eprintln!("calls:   {call_ids:?}");
    eprintln!("outputs: {output_ids:?}");
    let request = build_request(&p, projected, None, 0, None, None, true);
    let json = serde_json::to_string(&request).expect("serialize request");
    std::fs::write("/tmp/qaqh_diag_request.json", json).expect("write dump");

    let call_set: std::collections::HashSet<String> = call_ids
        .iter()
        .map(|s| s.split(':').next_back().unwrap_or("").to_string())
        .collect();
    let out_set: std::collections::HashSet<String> = output_ids.iter().cloned().collect();
    for call in &call_set {
        assert!(
            out_set
                .iter()
                .any(|o| o.split(' ').next_back() == Some(call)),
            "orphan call without output: {call}"
        );
    }
}

fn qa_msg(role: &str, content: Vec<ContentPart>) -> Message {
    Message::new(qaqh_tool_core::model::Role::from_name(role), content)
}

#[test]
fn assistant_text_never_sits_between_a_call_and_its_output() {
    let p = provider();
    let call = |id: &str| ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
            "type": "function_call", "call_id": id, "name": "read",
            "arguments": "{\"path\":\"a.md\"}", "status": "completed",
        })));
    let history = vec![
        Message::user("read both"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::text("我先读这两份文档。"),
                ContentPart::tool_use("call_a", "read", serde_json::json!({"path": "a.md"})),
                ContentPart::tool_use("call_b", "read", serde_json::json!({"path": "b.md"})),
                call("call_a"),
                call("call_b"),
            ],
        ),
        qa_msg(
            "tool",
            vec![ContentPart::ToolResult {
                tool_use_id: "call_a".into(),
                name: None,
                result: qaqh_tool_core::ToolOutputPayload::ok("a"),
            }],
        ),
        qa_msg(
            "tool",
            vec![ContentPart::ToolResult {
                tool_use_id: "call_b".into(),
                name: None,
                result: qaqh_tool_core::ToolOutputPayload::ok("b"),
            }],
        ),
    ];
    let projected = project_responses_messages(&history, &p.responses_compat);
    let assistant = &projected[1].parts;
    let text_at = assistant
        .iter()
        .position(|part| matches!(part, ContentPart::Text { text, .. } if text == "我先读这两份文档。"))
        .expect("正文必须保留");
    let first_call = assistant
        .iter()
        .position(|part| matches!(part, ContentPart::ToolCall(_)))
        .expect("回放的 function_call 必须转为类型化 ContentPart::ToolCall");
    assert!(
        text_at < first_call,
        "正文必须排在调用之前，否则会插在 call 与 output 之间：{:?}",
        assistant
    );
    assert_eq!(
        assistant.len(),
        3,
        "正文 + 两条回放调用，派生调用不得重复：{:?}",
        assistant
    );
    let chat_req = crate::ChatRequest::new(projected);
    crate::normalize(&chat_req, crate::Protocol::OpenAiResponses)
        .expect("回放的历史必须能通过 crate::normalize");
}

#[test]
fn responses_url_and_split() {
    assert_eq!(
        build_responses_url("https://api.openai.com/v1", None),
        "https://api.openai.com/v1/responses"
    );
    let (base, path) = split_url(&build_responses_url("https://x.com/api/v1", None));
    assert_eq!(
        (base.as_str(), path.as_str()),
        ("https://x.com", "/api/v1/responses")
    );
}

#[test]
fn first_system_goes_top_later_system_becomes_developer() {
    let msgs = vec![
        Message::system("base"),
        Message::system("catalog"),
        Message::developer("envelope"),
        Message::user("hi"),
    ];
    let out = project_responses_messages(&msgs, &provider().responses_compat);
    assert_eq!(out[0].role, Role::System);
    assert_eq!(out[1].role, Role::Developer);
    assert_eq!(out[2].role, Role::Developer);
    assert_eq!(out[3].role, Role::User);
}

#[test]
fn assistant_replays_raw_items_and_skips_duplicate_derivations() {
    let mut compat = provider().responses_compat.clone();
    compat.echo_reasoning_content = true;
    let raw_call = serde_json::json!({
        "type": "function_call", "call_id": "c1", "name": "exec", "arguments": "{\"a\":1}"
    });
    let msgs = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(raw_call)),
                ContentPart::tool_use("c1", "exec", serde_json::json!({"a": 1})),
                ContentPart::tool_use("c2", "read", serde_json::json!({"p": "x"})),
            ],
        ),
    ];
    let out = project_responses_messages(&msgs, &compat);
    let assistant = &out[1];
    let provider_items = assistant
        .parts
        .iter()
        .filter(|p| matches!(p, ContentPart::ServerItem(_)))
        .count();
    let calls: Vec<&WireToolCall> = assistant
        .parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolCall(c) => Some(c),
            _ => None,
        })
        .collect();
    assert_eq!(
        provider_items, 0,
        "function_call 必须转为类型化 ToolCall，不得残留 ProviderItem"
    );
    assert_eq!(
        calls.len(),
        2,
        "call_id 已被回放覆盖的派生 ToolUse 不再合成（防双份），c1 + c2 共两条"
    );
    assert_eq!(calls[0].id.as_deref(), Some("c1"));
    assert_eq!(calls[1].id.as_deref(), Some("c2"));
}

#[test]
fn native_read_image_tool_result_precedes_its_image_attachment() {
    let compat = provider().responses_compat;
    let messages = vec![
        Message::user("inspect this image"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                        "type": "custom_tool_call",
                        "id": "ctc_read_image",
                        "call_id": "call_read_image",
                        "name": "read_image",
                        "input": "{\"image_index\":0}",
                        "status": "completed"
                    }))),
                ContentPart::tool_use("call_read_image", "read_image", serde_json::json!({"image_index": 0})),
            ],
        ),
        qa_msg(
            "tool",
            vec![
                ContentPart::ToolResult {
                    tool_use_id: "call_read_image".into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("Image read successfully."),
                },
                ContentPart::Image {
                    mime_type: "image/png".into(),
                    data: "aGVsbG8=".into(),
                },
            ],
        ),
    ];

    let projected = project_responses_messages(&messages, &compat);
    assert_eq!(
        projected
            .iter()
            .map(|message| message.role.clone())
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert!(matches!(
        &projected[1].parts[0],
        ContentPart::NativeToolCall(call) if call.call_id == "call_read_image"
    ));
    assert!(matches!(
        &projected[2].parts[0],
        ContentPart::ToolResult { tool_use_id, .. } if tool_use_id == "call_read_image"
    ));
    assert!(
        projected[3]
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::Image { .. }))
    );
}

#[test]
fn stale_tool_images_are_stubbed_across_user_boundary() {
    let _guard = crate::sdk_common::test_support::DataDirGuard::acquire();
    let compat = provider().responses_compat;
    let b64 = "Zm9vYmFy";
    let sha = qaqh_config_schema::image_store::store_image_b64(b64, "image/png").expect("store image b64");
    let tool = |id: &str| {
        qa_msg(
            "tool",
            vec![
                ContentPart::ToolResult {
                    tool_use_id: id.into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("image attached"),
                },
                ContentPart::ImageRef {
                    sha256: sha.clone(),
                    mime_type: "image/png".into(),
                    bytes_len: b64.len(),
                },
            ],
        )
    };
    let messages = vec![
        Message::user("round 1"),
        qa_msg(
            "assistant",
            vec![ContentPart::tool_use("call-1", "read_image", serde_json::json!({"path": "a.png"}))],
        ),
        tool("call-1"),
        Message::user("round 2"),
        qa_msg(
            "assistant",
            vec![ContentPart::tool_use("call-2", "read_image", serde_json::json!({"path": "a.png"}))],
        ),
        tool("call-2"),
    ];
    let projected = project_responses_messages(&messages, &compat);
    let tools: Vec<_> = projected.iter().filter(|m| m.role == Role::Tool).collect();
    assert_eq!(tools.len(), 2);
    let ContentPart::ToolResult { result: stale, .. } = &tools[0].parts[0] else {
        panic!("expected tool result part");
    };
    assert!(
        stale.text.contains("image removed from replay"),
        "stale 工具结果必须带说明行"
    );
    let ContentPart::ToolResult { result: fresh, .. } = &tools[1].parts[0] else {
        panic!("expected tool result part");
    };
    assert!(
        !fresh.text.contains("image removed from replay"),
        "当轮工具结果不得带说明行"
    );
    let media = projected
        .iter()
        .filter(|m| m.role == Role::User && m.parts.iter().any(|p| matches!(p, ContentPart::Image { .. })))
        .count();
    assert_eq!(media, 1, "只有当轮的图产生合成 user 媒体消息");
}

#[test]
fn echo_gating_drops_reasoning_items_and_bodies() {
    let mut compat = provider().responses_compat.clone();
    compat.echo_reasoning_content = false;
    let msgs = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({"type": "reasoning", "summary": []}))),
                ContentPart::reasoning_with_kind("text".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text)),
            ],
        ),
    ];
    let out = project_responses_messages(&msgs, &compat);

    assert_eq!(out.len(), 1, "reasoning-only assistant 应被丢弃：{out:?}");
}

#[test]
fn replayed_provider_items_always_carry_summary() {
    let mut compat = provider().responses_compat.clone();
    compat.echo_reasoning_content = true;
    compat.echo_web_search_call = true;
    let msgs = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![

                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({"type": "reasoning"}))),
                ContentPart::WebSearchCall {
                    id: "ws_1".into(),
                    action: serde_json::json!({"type": "search"}),
                },
            ],
        ),
    ];
    let out = project_responses_messages(&msgs, &compat);
    let assistant = &out[1];
    let items: Vec<serde_json::Value> = assistant
        .parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::ServerItem(it) => Some(it.provider_state.data.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(items.len(), 2, "raw reasoning + 派生 web_search_call");
    for item in &items {
        let it = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        assert!(
            item.get("summary").is_some(),
            "{it} 回放 item 必须带 summary（OpenAI 400 守卫）：{item}"
        );
    }

    assert_eq!(items[0]["summary"], serde_json::json!([]));
    assert_eq!(items[1]["summary"], serde_json::json!([]));
    assert_eq!(items[1]["id"], "ws_1");
}

#[test]
fn search_alias_roundtrip() {
    let mut p = provider();
    p.responses_compat.search_function_alias = Some("web_search_tool".into());
    let compat = p.responses_compat.clone();
    let td = ToolDef {
        call_type: "function".into(),
        function: qaqh_tool_core::ToolFunction {
            name: "search".into(),
            description: "d".into(),
            parameters: serde_json::json!({"type": "object"}),
        },
    };
    let req = build_request(
        &p,
        vec![WireMessage::user("hi")],
        Some(vec![td]),
        100,
        None,
        None,
        true,
    );
    assert_eq!(req.tools[0].name, "web_search_tool");
    assert_eq!(
        canonical_function_name("web_search_tool", &compat),
        "search"
    );
}

#[test]
fn apply_patch_freeform_moves_the_tool_into_a_native_custom_declaration() {

    let mut p = provider();
    p.responses_compat.apply_patch_freeform = true;
    let td = |name: &str| ToolDef {
        call_type: "function".into(),
        function: qaqh_tool_core::ToolFunction {
            name: name.into(),
            description: "d".into(),
            parameters: serde_json::json!({"type": "object"}),
        },
    };
    let req = build_request(
        &p,
        vec![WireMessage::user("hi")],
        Some(vec![td("apply_patch"), td("exec")]),
        100,
        None,
        None,
        true,
    );

    assert_eq!(req.tools.len(), 1);
    assert_eq!(req.tools[0].name, "exec");
    let [ToolDeclaration::Tool { tool }] = req.tool_declarations.as_slice() else {
        panic!(
            "expected exactly one top-level declaration: {:?}",
            req.tool_declarations
        );
    };
    let ScopedToolDeclaration::Custom {
        name,
        description,
        format,
    } = tool
    else {
        panic!("expected a custom declaration: {tool:?}");
    };
    assert_eq!(name, "apply_patch");

    assert_eq!(description, "");
    assert_eq!(*format, CustomToolFormat::Text);
}

#[test]
fn freeform_custom_call_wraps_raw_patch_into_the_canonical_field() {

    let call = crate::NativeToolCall {
        kind: crate::NativeToolKind::Custom,
        namespace: None,
        name: "apply_patch".into(),
        call_id: "call_1".into(),
        item_id: Some("ctc_1".into()),
        payload: crate::NativeToolPayload::RawText("*** Begin Patch\n*** End Patch".into()),
        completion: crate::NativeToolCompletion::Completed,
        provider_state: None,
    };
    let blocks = freeform_custom_blocks(&call).expect("custom apply_patch must adapt");
    assert_eq!(blocks.len(), 2);
    let ContentPart::ToolCall(crate::ToolCall { id, name, arguments: input, .. }) = &blocks[0]
    else {
        panic!("expected a ToolUse block: {:?}", blocks[0]);
    };
    assert_eq!(id.as_deref(), Some("call_1"));
    assert_eq!(name, "apply_patch");
    assert_eq!(
        input,
        &serde_json::json!({ "input": "*** Begin Patch\n*** End Patch" })
    );
    let ContentPart::ServerItem(crate::ServerItem { provider_state: crate::ProviderState { data: item, .. }, .. }) = &blocks[1] else {
        panic!("expected a ResponseOutputItem block: {:?}", blocks[1]);
    };
    assert_eq!(item["type"], "custom_tool_call");
    assert_eq!(item["call_id"], "call_1");
    assert_eq!(item["input"], "*** Begin Patch\n*** End Patch");

    let mut function_call = call.clone();
    function_call.kind = crate::NativeToolKind::Function;
    assert!(freeform_custom_blocks(&function_call).is_none());
    let mut incomplete = call.clone();
    incomplete.completion = crate::NativeToolCompletion::Receiving;
    assert!(freeform_custom_blocks(&incomplete).is_none());
}

#[test]
fn effort_clamps_to_declared_bound() {

    assert_eq!(
        clamp_effort(Some("max".into()), "high"),
        ReasoningEffort::High
    );

    assert_eq!(
        clamp_effort(Some("max".into()), "xhigh"),
        ReasoningEffort::XHigh
    );

    assert_eq!(
        clamp_effort(Some("none".into()), "high"),
        ReasoningEffort::Low
    );
    assert_eq!(
        clamp_effort(Some("turbo".into()), "max"),
        ReasoningEffort::Max
    );
    assert_eq!(clamp_effort(None, "high"), ReasoningEffort::Medium);
}

#[test]
fn selected_xhigh_is_transmitted_when_the_provider_sets_no_ceiling() {
    let request = build_request(
        &provider(),
        vec![WireMessage::user("hi")],
        None,
        128,
        Some("xhigh".into()),
        None,
        true,
    );
    assert_eq!(
        request.reasoning.and_then(|reasoning| reasoning.effort),
        Some(ReasoningEffort::XHigh)
    );
}

#[test]
fn explicit_high_ceiling_still_clamps_above_it() {
    let mut provider = provider();
    provider.responses_compat.effort_max = Some("high".into());
    let request = build_request(
        &provider,
        vec![WireMessage::user("hi")],
        None,
        128,
        Some("xhigh".into()),
        None,
        true,
    );
    assert_eq!(
        request.reasoning.and_then(|reasoning| reasoning.effort),
        Some(ReasoningEffort::High)
    );
}

#[test]
fn siwc_plan_request_omits_every_forbidden_field() {
    let mut p = provider();
    p.responses_compat.siwc_plan = true;

    p.responses_compat.supports_user = true;
    p.responses_compat.web_search = true;
    p.prompt_cache_key = Some("seed-1".into());
    let request = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        4096,
        Some("high".into()),
        Some("u42".into()),
        true,
    );
    assert!(
        request.max_output_tokens.is_none(),
        "max_output_tokens 被禁"
    );
    assert!(
        request.server_tools.is_empty(),
        "plan 路由不提供 hosted 工具"
    );
    assert_eq!(request.extra_body["store"], serde_json::json!(false));
    assert_eq!(
        request.extra_body["parallel_tool_calls"],
        serde_json::json!(true)
    );
    for field in SIWC_PLAN_FORBIDDEN_EXTRA_FIELDS {
        assert!(
            !request.extra_body.contains_key(*field),
            "plan 请求体不得出现 {field}: {:?}",
            request.extra_body
        );
    }
    let opts = build_options(&p, &GateRetryPolicy::default());
    assert!(
        opts.provider_request.prompt_cache_key.as_deref() == Some("seed-1"),
        "prompt_cache_key 不在禁用清单里，plan 路由必须下发（缓存亲和）"
    );
}

#[test]
fn siwc_plan_strip_cannot_be_bypassed() {
    let mut p = provider();
    p.responses_compat.siwc_plan = true;
    let mut request = build_request(&p, vec![WireMessage::user("hi")], None, 0, None, None, true);
    for field in SIWC_PLAN_FORBIDDEN_EXTRA_FIELDS {
        request
            .extra_body
            .insert((*field).to_string(), serde_json::json!("injected"));
    }
    request.server_tools = vec![ServerTool::WebSearch];
    request.max_output_tokens = Some(99);
    apply_siwc_plan(&p, &mut request);
    assert!(request.max_output_tokens.is_none());
    assert!(request.server_tools.is_empty());
    for field in SIWC_PLAN_FORBIDDEN_EXTRA_FIELDS {
        assert!(!request.extra_body.contains_key(*field), "{field} 未被摘除");
    }
    assert_eq!(
        request.extra_body["store"],
        serde_json::json!(false),
        "store:false 必须保留"
    );
}

#[test]
fn siwc_plan_replayed_reasoning_items_carry_no_content() {
    let mut p = provider();
    p.responses_compat.siwc_plan = true;
    p.responses_compat.echo_reasoning_content = true;
    let history = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": "s"}],
                    "content": [{"type": "reasoning_text", "text": "cot"}],
                })))],
        ),
        qa_msg(
            "assistant",
            vec![ContentPart::reasoning_with_kind("derived".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text))],
        ),
    ];
    let projected = project_responses_messages(&history, &p.responses_compat);
    let request = build_request(&p, projected, None, 0, None, None, true);
    let mut reasoning = 0;
    for msg in &request.messages {
        for part in &msg.parts {
            if let ContentPart::ServerItem(item) = part
                && item
                    .provider_state
                    .data
                    .get("type")
                    .and_then(|v| v.as_str())
                    == Some("reasoning")
            {
                reasoning += 1;
                assert!(
                    item.provider_state.data.get("content").is_none(),
                    "reasoning item 的 content 必须被摘除：{:?}",
                    item.provider_state.data
                );
                assert!(
                    item.provider_state.data.get("summary").is_some(),
                    "summary 收口不受影响（schema 必填）：{:?}",
                    item.provider_state.data
                );
            }
        }
    }
    assert_eq!(reasoning, 2, "原样回放 + 派生合成两条来源都要投影出来");
}

#[test]
fn siwc_plan_reasoning_content_strip_cannot_be_bypassed() {
    let mut p = provider();
    p.responses_compat.siwc_plan = true;
    let mut request = build_request(
        &p,
        vec![WireMessage::new(
            Role::Assistant,
            vec![provider_state_item(serde_json::json!({
                "type": "reasoning",
                "summary": [],
                "content": [{"type": "reasoning_text", "text": "injected"}],
            }))],
        )],
        None,
        0,
        None,
        None,
        true,
    );

    apply_siwc_plan(&p, &mut request);
    let msg = &request.messages[0];
    let ContentPart::ServerItem(item) = &msg.parts[0] else {
        panic!("期望 ProviderItem");
    };
    assert!(item.provider_state.data.get("content").is_none());
}

#[test]
fn non_plan_endpoints_keep_replayed_reasoning_content() {
    let p = provider();
    let mut compat = p.responses_compat.clone();
    compat.echo_reasoning_content = true;
    let history = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![ContentPart::reasoning_with_kind("cot".to_string(), Some(qaqh_tool_core::model::ReasoningKind::Text))],
        ),
    ];
    let request = build_request(
        &p,
        project_responses_messages(&history, &compat),
        None,
        0,
        None,
        None,
        true,
    );
    let mut found = false;
    for msg in &request.messages {
        for part in &msg.parts {
            if let ContentPart::ServerItem(item) = part {
                assert_eq!(
                    item.provider_state.data["content"][0]["text"],
                    serde_json::json!("cot"),
                    "非 plan 端点保持原样回放"
                );
                found = true;
            }
        }
    }
    assert!(found, "派生 reasoning item 应被投影出来");
}

#[test]
fn account_headers_flow_into_request_options() {
    let mut p = provider();
    p.chatgpt_account_headers = vec![
        ("chatgpt-account-id".to_string(), "acct_123".to_string()),
        ("x-openai-fedramp".to_string(), "true".to_string()),
    ];
    let opts = build_options(&p, &GateRetryPolicy::default());
    assert_eq!(
        opts.headers
            .get("chatgpt-account-id")
            .and_then(|v| v.to_str().ok()),
        Some("acct_123")
    );
    assert_eq!(
        opts.headers
            .get("x-openai-fedramp")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    let opts = build_options(&provider(), &GateRetryPolicy::default());
    assert!(opts.headers.get("chatgpt-account-id").is_none());
}

#[test]
fn session_affinity_headers_flow_into_request_options() {
    let mut p = provider();
    p.responses_compat.siwc_plan = true;
    p.chatgpt_account_headers = vec![
        ("session-id".to_string(), "sess-7".to_string()),
        ("thread-id".to_string(), "sess-7".to_string()),
        ("x-client-request-id".to_string(), "sess-7".to_string()),
    ];
    let opts = build_options(&p, &GateRetryPolicy::default());
    for name in ["session-id", "thread-id", "x-client-request-id"] {
        assert_eq!(
            opts.headers.get(name).and_then(|v| v.to_str().ok()),
            Some("sess-7"),
            "{name} 必须出现在出站请求头里"
        );
    }
}

#[test]
fn deepseek_account_headers_flow_into_request_options() {
    let mut p = provider();
    p.deepseek_account_headers = vec![
        (
            "x-deepseek-harness-session-id".to_string(),
            "0198f1a0-session-uuid".to_string(),
        ),
        (
            "x-deepseek-harness-user-id".to_string(),
            "user-dsh-001".to_string(),
        ),
    ];
    let opts = build_options(&p, &GateRetryPolicy::default());
    assert_eq!(
        opts.headers
            .get("x-deepseek-harness-session-id")
            .and_then(|v| v.to_str().ok()),
        Some("0198f1a0-session-uuid")
    );
    assert_eq!(
        opts.headers
            .get("x-deepseek-harness-user-id")
            .and_then(|v| v.to_str().ok()),
        Some("user-dsh-001")
    );
    let opts_default = build_options(&provider(), &GateRetryPolicy::default());
    assert!(
        opts_default
            .headers
            .get("x-deepseek-harness-session-id")
            .is_none()
    );
    assert!(
        opts_default
            .headers
            .get("x-deepseek-harness-user-id")
            .is_none()
    );
}

#[test]
fn strip_prior_turn_reasoning_keeps_active_turn_and_strips_encrypted_content_plaintext() {
    let mut compat = provider().responses_compat.clone();
    compat.echo_reasoning_content = true;
    compat.strip_prior_turn_reasoning = true;
    compat.strip_replayed_reasoning_content = true;

    let prior_reasoning = serde_json::json!({
        "type": "reasoning",
        "id": "rs_prior",
        "status": "completed",
        "summary": [],
        "content": [{"type": "reasoning_text", "text": "huge prior turn cot"}],
        "encrypted_content": "enc-prior-uuid"
    });
    let active_reasoning = serde_json::json!({
        "type": "reasoning",
        "id": "rs_active",
        "status": "completed",
        "summary": [],
        "content": [{"type": "reasoning_text", "text": "active turn cot"}],
        "encrypted_content": "enc-active-uuid"
    });

    let msgs = vec![
        Message::user("turn 1"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(prior_reasoning)),
                ContentPart::text("turn 1 answer"),
            ],
        ),
        Message::user("turn 2"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(active_reasoning)),
                ContentPart::tool_use("c1", "read", serde_json::json!({"path": "a.rs"})),
            ],
        ),
    ];

    let out = project_responses_messages(&msgs, &compat);
    let prior_assistant = &out[1];
    assert_eq!(prior_assistant.role, Role::Assistant);
    assert!(
        !prior_assistant
            .parts
            .iter()
            .any(|p| matches!(p, ContentPart::ServerItem(_))),
        "prior turn reasoning must be stripped: {prior_assistant:?}"
    );

    let active_assistant = &out[3];
    let active_server_items: Vec<&serde_json::Value> = active_assistant
        .parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::ServerItem(item) => Some(item.payload()),
            _ => None,
        })
        .collect();
    assert_eq!(active_server_items.len(), 1);
    assert_eq!(
        active_server_items[0].get("encrypted_content").and_then(|v| v.as_str()),
        Some("enc-active-uuid")
    );
    assert!(
        active_server_items[0].get("content").is_none(),
        "plaintext content must be stripped when encrypted_content is present: {:?}",
        active_server_items[0]
    );
}

#[test]
fn replayed_items_drop_unprefixed_ids() {
    let compat = provider().responses_compat;
    let msgs = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                        "type": "reasoning", "id": "badid", "summary": [],
                    }))),
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                        "type": "reasoning", "id": "rs_abc", "summary": [],
                    }))),
            ],
        ),
    ];
    let out = project_responses_messages(&msgs, &compat);
    let items: Vec<serde_json::Value> = out[1]
        .parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::ServerItem(it) => Some(it.provider_state.data.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(items.len(), 2);
    assert!(
        items[0].get("id").is_none(),
        "无前缀 id 必须摘除: {items:?}"
    );
    assert_eq!(items[1]["id"], "rs_abc", "合法前缀 id 原样保留");
}

#[test]
fn non_plan_endpoints_keep_the_current_wire_shape() {
    let mut p = provider();
    p.responses_compat.supports_user = true;
    p.responses_compat.web_search = true;
    let request = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        4096,
        None,
        Some("u1".into()),
        true,
    );
    assert_eq!(request.max_output_tokens, Some(4096));
    assert_eq!(request.server_tools, vec![ServerTool::WebSearch]);
    assert_eq!(request.extra_body["user"], serde_json::json!("u1"));
}

#[test]
fn typed_switches_and_reserved_body_members() {
    let mut p = provider();
    p.responses_compat.supports_user = true;
    p.responses_compat.web_search = true;
    p.prompt_cache_key = Some("seed-1".into());
    let req = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        0,
        None,
        Some("u42".into()),
        true,
    );
    assert_eq!(req.server_tools, vec![ServerTool::WebSearch]);
    assert_eq!(req.extra_body["store"], serde_json::json!(false));
    assert_eq!(
        req.extra_body["parallel_tool_calls"],
        serde_json::json!(true)
    );
    assert_eq!(req.extra_body["user"], serde_json::json!("u42"));
    assert!(
        req.max_output_tokens.is_none(),
        "0 = 不发 max_output_tokens"
    );
    let opts = build_options(&p, &GateRetryPolicy::default());
    assert_eq!(
        opts.provider_request.prompt_cache_key.as_deref(),
        Some("seed-1")
    );
}

#[test]
fn usage_maps_deepseek_cache_and_reasoning() {
    let u = WireUsage {
        input_tokens: Some(1000),
        output_tokens: Some(50),
        total_tokens: Some(1050),
        cache_read_tokens: Some(700),
        cache_write_tokens: None,
        reasoning_tokens: Some(20),
        raw: None,
    };
    let info = usage_to_info_responses(&u);
    assert_eq!(info.prompt_cache_hit_tokens, 700);
    assert_eq!(info.prompt_cache_miss_tokens, 300);
    assert_eq!(info.reasoning_tokens, 20);
    assert_eq!(info.cache_usage_reported, Some(true));
    let silent = WireUsage {
        input_tokens: Some(10),
        output_tokens: Some(1),
        total_tokens: Some(11),
        cache_read_tokens: None,
        cache_write_tokens: None,
        reasoning_tokens: None,
        raw: None,
    };
    let info = usage_to_info_responses(&silent);
    assert_eq!(
        info.prompt_cache_miss_tokens, 0,
        "端点未上报 cached 时 miss=0（旧语义）"
    );
    assert_eq!(info.cache_usage_reported, Some(false));
}

#[test]
fn incomplete_event_reads_as_terminal_with_reason_and_items() {
    let event = serde_json::json!({
        "type": "response.incomplete",
        "response": {
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [
                {"type": "message", "role": "assistant", "content": [
                    {"type": "output_text", "text": "half a story"}]},
                {"type": "function_call", "call_id": "c1", "name": "exec",
                 "arguments": "{\"command\":\"x\"}"}
            ],
            "usage": {"input_tokens": 9, "output_tokens": 3, "total_tokens": 12}
        }
    });
    let term = interpret_provider_stream(&event.to_string(), &ResponsesCompat::default())
        .expect("incomplete terminal");
    assert!(!term.is_failed);
    assert_eq!(term.stop_reason.as_deref(), Some("max_output_tokens"));

    assert_eq!(
        term.raw_message.parts.len(),
        2,
        "{:?}",
        term.raw_message.parts
    );
    assert!(matches!(
        &term.raw_message.parts[0],
        ContentPart::ServerItem(..)
    ));
    assert!(matches!(
        &term.raw_message.parts[1],
        ContentPart::ToolCall(crate::ToolCall { id, .. }) if id.as_deref() == Some("c1")
    ));
    assert!(term.usage.is_some());
}

#[test]
fn failed_event_reads_as_fatal() {
    let event = serde_json::json!({
        "type": "response.failed",
        "response": {"error": {"message": "server is overloaded"}}
    });
    let term = interpret_provider_stream(&event.to_string(), &ResponsesCompat::default())
        .expect("failed terminal");
    assert!(term.is_failed);
    assert_eq!(term.failure_message, "server is overloaded");
}

#[test]
fn sanitizer_strips_nonstructural_keys() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {
            "cmd": {"type": ["string", "null"], "format": "shell", "default": "ls"},
            "n": {"minimum": 1}
        },
        "required": ["cmd", 5]
    });
    let cleaned = sanitize_openai_schema(&schema);

    assert_eq!(
        cleaned["properties"]["cmd"]["type"],
        serde_json::json!(["string", "null"])
    );
    assert!(cleaned["properties"]["cmd"].get("format").is_none());
    assert_eq!(cleaned["properties"]["n"]["type"], "number");
    assert_eq!(cleaned["required"], serde_json::json!(["cmd"]));
}

#[test]
fn reconcile_drops_corrupt_duplicate_when_terminal_carries_same_name() {
    let mut blocks = vec![ContentPart::tool_use("call_1", "apply_patch", serde_json::json!({"patch": "*** Begin Patch\n*** End Patch"}))];

    let mut streamed = HashMap::new();
    streamed.insert(
        0usize,
        (
            "fc_1".to_string(),
            "apply_patch".to_string(),
            "{\"patch\": \"*** Begin Pa".to_string(),
        ),
    );
    reconcile_streamed_tool_calls(&mut blocks, &streamed);
    assert_eq!(blocks.len(), 1, "损坏副本不得入执行面：{blocks:?}");
}

#[test]
fn reconcile_keeps_null_truth_when_terminal_lacks_the_call() {
    let mut blocks: Vec<ContentPart> = Vec::new();
    let mut streamed = HashMap::new();
    streamed.insert(
        0usize,
        (
            "call_1".to_string(),
            "apply_patch".to_string(),
            "{\"patch\": \"*** Begin Pa".to_string(),
        ),
    );
    reconcile_streamed_tool_calls(&mut blocks, &streamed);
    assert_eq!(blocks.len(), 1);
    match &blocks[0] {
        ContentPart::ToolCall(crate::ToolCall { id, name, arguments: input, .. }) => {
            assert_eq!(id.as_deref(), Some("call_1"));
            assert_eq!(name, "apply_patch");
            assert!(input.is_null(), "损坏参数保持 Null 真值: {input:?}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn reconcile_treats_aliased_ids_with_identical_args_as_duplicate() {
    let mut blocks = vec![ContentPart::tool_use("call_1", "read", serde_json::json!({"path": "a.rs"}))];
    let mut streamed = HashMap::new();
    streamed.insert(
        0usize,
        (
            "fc_1".to_string(),
            "read".to_string(),
            "{\"path\": \"a.rs\"}".to_string(),
        ),
    );
    reconcile_streamed_tool_calls(&mut blocks, &streamed);
    assert_eq!(blocks.len(), 1, "别名 id + 同参不得重复执行: {blocks:?}");
}

#[test]
fn parallel_tool_calls_with_read_image_place_attachments_after_all_tool_results() {
    let mut compat = provider().responses_compat;
    compat.apply_patch_freeform = true;
    let messages = vec![
        Message::user("inspect image and patch"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::tool_use("call_img", "read_image", serde_json::json!({"path": "a.png"})),
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                        "type": "custom_tool_call",
                        "id": "ctc_patch",
                        "call_id": "call_patch",
                        "name": "apply_patch",
                        "input": "*** Begin Patch\n*** End Patch",
                        "status": "completed"
                    }))),
                ContentPart::tool_use("call_patch", "apply_patch", serde_json::json!({"input": "*** Begin Patch\n*** End Patch"})),
            ],
        ),
        qa_msg(
            "tool",
            vec![
                ContentPart::ToolResult {
                    tool_use_id: "call_img".into(),
                    name: None,
                    result: qaqh_tool_core::ToolOutputPayload::ok("ok"),
                },
                ContentPart::Image {
                    mime_type: "image/png".into(),
                    data: "aGVsbG8=".into(),
                },
            ],
        ),
        qa_msg(
            "tool",
            vec![ContentPart::ToolResult {
                tool_use_id: "call_patch".into(),
                name: None,
                result: qaqh_tool_core::ToolOutputPayload::ok("patched"),
            }],
        ),
    ];

    let projected = project_responses_messages(&messages, &compat);
    assert_eq!(
        projected
            .iter()
            .map(|m| m.role.clone())
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::Tool, Role::Tool, Role::User]
    );
    let chat_req = crate::ChatRequest::new(projected);
    let (normalized, _) = crate::normalize(&chat_req, crate::Protocol::OpenAiResponses)
        .expect("并行工具+图片必须通过 normalize");
    assert_eq!(normalized.messages.len(), 5);
    assert!(
        normalized
            .messages
            .last()
            .is_some_and(|m| m.parts.iter().any(|p| matches!(p, ContentPart::Image { .. })))
    );
}

#[test]
fn incomplete_custom_tool_and_freeform_retry_roundtrip_passes_normalize() {
    let mut compat = provider().responses_compat;
    compat.apply_patch_freeform = true;
    compat.search_function_alias = Some("local_search".into());
    let incomplete_event = serde_json::json!({
        "type": "response.incomplete",
        "response": {
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [
                {"type": "function_call", "call_id": "c_search", "name": "local_search", "arguments": "{\"q\":\"x\"}"},
                {"type": "custom_tool_call", "id": "badid", "call_id": "c_patch", "name": "apply_patch", "input": "*** Begin", "status": "in_progress"}
            ]
        }
    });
    let term = interpret_provider_stream(&incomplete_event.to_string(), &compat)
        .expect("incomplete terminal");
    assert!(term.raw_message.parts.iter().any(|b| matches!(
        b,
        ContentPart::ToolCall(crate::ToolCall { id, name, .. })
            if id.as_deref() == Some("c_search") && name == "search"
    )));
    assert!(term.raw_message.parts.iter().any(|b| matches!(
        b,
        ContentPart::ToolCall(crate::ToolCall { id, name, arguments: input, .. })
            if id.as_deref() == Some("c_patch")
                && name == "apply_patch"
                && input.is_null()
    )));
    assert!(
        !term
            .raw_message
            .parts
            .iter()
            .any(|b| matches!(b, ContentPart::ServerItem(..))),
        "未完成的 custom_tool_call 不得作为 ResponseOutputItem 回存"
    );

    let history = vec![
        Message::user("fix"),
        qa_msg(
            "assistant",
            vec![ContentPart::tool_use("c_patch", "apply_patch", serde_json::json!({}))],
        ),
        Message::tool_result("c_patch", qaqh_tool_core::ToolOutputPayload::error("cut off")),
    ];
    let projected = project_responses_messages(&history, &compat);
    assert!(matches!(
        &projected[1].parts[0],
        ContentPart::NativeToolCall(call) if call.kind == crate::NativeToolKind::Custom && call.call_id == "c_patch"
    ));
    let chat_req = crate::ChatRequest::new(projected);
    crate::normalize(&chat_req, crate::Protocol::OpenAiResponses)
        .expect("B 路重试回放必须通过 normalize");
}

#[test]
fn native_call_replay_strips_unprefixed_item_id() {
    let compat = provider().responses_compat;
    let history = vec![
        Message::user("go"),
        qa_msg(
            "assistant",
            vec![ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                    "type": "custom_tool_call",
                    "id": "badid",
                    "call_id": "call_1",
                    "name": "apply_patch",
                    "input": "*** Begin Patch\n*** End Patch",
                    "status": "completed"
                })))],
        ),
        Message::tool_result("call_1", qaqh_tool_core::ToolOutputPayload::ok("ok")),
    ];
    let projected = project_responses_messages(&history, &compat);
    assert!(matches!(
        &projected[1].parts[0],
        ContentPart::NativeToolCall(call) if call.item_id.is_none()
    ));
}

#[test]
fn reconcile_preserves_parallel_identical_calls_with_distinct_real_ids() {
    let mut blocks = vec![ContentPart::tool_use("call_1", "read", serde_json::json!({"path": "a.rs"}))];
    let mut streamed = HashMap::new();
    streamed.insert(
        1usize,
        (
            "call_2".to_string(),
            "read".to_string(),
            "{\"path\": \"a.rs\"}".to_string(),
        ),
    );
    streamed.insert(
        2usize,
        (
            "call_3".to_string(),
            "read".to_string(),
            "{\"path\": \"broken".to_string(),
        ),
    );
    reconcile_streamed_tool_calls(&mut blocks, &streamed);
    assert_eq!(blocks.len(), 3, "不同真实 call_id 的同参调用与损坏调用都必须保留: {blocks:?}");
    assert!(matches!(
        &blocks[2],
        ContentPart::ToolCall(crate::ToolCall { id, arguments: input, .. }) if id.as_deref() == Some("call_3") && input.is_null()
    ));
}

#[test]
fn resps_had_output_counts_native_tool_events() {
    let mut resp = Resps::default();
    assert!(!resp.had_output());
    resp.had_native_output = true;
    assert!(resp.had_output());
}

#[test]
fn assistant_replay_preserves_tool_use_order_across_function_and_custom_calls() {
    let mut compat = provider().responses_compat;
    compat.apply_patch_freeform = true;
    let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-1\n+2\n*** End Patch";
    let history = vec![
        Message::user("read then patch"),
        qa_msg(
            "assistant",
            vec![
                ContentPart::tool_use("call_1", "read", serde_json::json!({"path": "a.txt"})),
                ContentPart::tool_use("call_2", "apply_patch", serde_json::json!({"input": patch})),
                ContentPart::ServerItem(crate::ServerItem::responses(serde_json::json!({
                        "type": "custom_tool_call",
                        "id": "ctc_2",
                        "call_id": "call_2",
                        "name": "apply_patch",
                        "input": patch,
                        "status": "completed"
                    }))),
            ],
        ),
        Message::tool_result("call_1", qaqh_tool_core::ToolOutputPayload::ok("1")),
        Message::tool_result("call_2", qaqh_tool_core::ToolOutputPayload::ok("patched")),
    ];

    let projected = project_responses_messages(&history, &compat);
    let call_order: Vec<String> = projected[1]
        .parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolCall(c) => c.id.clone(),
            ContentPart::NativeToolCall(c) => Some(c.call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        call_order,
        vec!["call_1".to_string(), "call_2".to_string()],
        "outbound replay must preserve ToolUse order across function_call and custom_tool_call"
    );
    let chat_req = crate::ChatRequest::new(projected);
    crate::normalize(&chat_req, crate::Protocol::OpenAiResponses)
        .expect("replayed interleaved history must pass normalize");
}

#[test]
fn openrouter_responses_emits_attribution_headers_session_id_and_provider_routing() {
    let p = ProviderConfig::responses(
        "https://openrouter.ai/api/v1",
        "sk-or-test",
        "tencent/hy4-flash",
        None,
    )
    .with_openrouter_routing(Some(qaqh_config_schema::provider::OpenRouterProviderRouting {
        only: vec!["tencent/fp8".into()],
        allow_fallbacks: Some(false),
        ..Default::default()
    }));

    let opts = build_options_with_user(
        &p,
        Some("ses_01ARZ3NDEKTSV4RRFFQ69G5FAV"),
        &GateRetryPolicy::default(),
    );
    assert_eq!(
        opts.headers.get("http-referer").and_then(|v| v.to_str().ok()),
        Some(crate::gateway::OPENROUTER_HTTP_REFERER)
    );
    assert_eq!(
        opts.headers
            .get("x-openrouter-title")
            .and_then(|v| v.to_str().ok()),
        Some(crate::gateway::OPENROUTER_TITLE)
    );
    assert_eq!(
        opts.headers
            .get("x-openrouter-categories")
            .and_then(|v| v.to_str().ok()),
        Some(crate::gateway::OPENROUTER_CATEGORIES)
    );
    assert_eq!(
        opts.headers.get("x-session-id").and_then(|v| v.to_str().ok()),
        Some("ses_01ARZ3NDEKTSV4RRFFQ69G5FAV")
    );

    let req = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        1024,
        None,
        Some("ses_01ARZ3NDEKTSV4RRFFQ69G5FAV".into()),
        true,
    );
    assert_eq!(
        req.extra_body["provider"],
        serde_json::json!({
            "only": ["tencent/fp8"],
            "allow_fallbacks": false
        })
    );
    assert_eq!(
        req.extra_body["session_id"],
        serde_json::json!("ses_01ARZ3NDEKTSV4RRFFQ69G5FAV")
    );
}

#[test]
fn openrouter_custom_headers_override_defaults_and_non_openrouter_stays_clean() {
    let p = ProviderConfig::responses("https://openrouter.ai/api/v1", "sk", "m", None)
        .with_custom_headers(vec![
            ("X-OpenRouter-Title".into(), "CustomTitle".into()),
            ("X-Custom-Header".into(), "abc".into()),
        ]);
    let opts = build_options_with_user(&p, Some("bad session id!"), &GateRetryPolicy::default());
    assert_eq!(
        opts.headers
            .get("x-openrouter-title")
            .and_then(|v| v.to_str().ok()),
        Some("CustomTitle")
    );
    assert_eq!(
        opts.headers
            .get("x-custom-header")
            .and_then(|v| v.to_str().ok()),
        Some("abc")
    );
    assert!(
        opts.headers.get("x-session-id").is_none(),
        "非法字符 session_id 不得下发给 OpenRouter"
    );

    let non_or = provider().with_custom_headers(vec![("X-Custom".into(), "1".into())]);
    let non_or_opts =
        build_options_with_user(&non_or, Some("ses_01A"), &GateRetryPolicy::default());
    assert!(non_or_opts.headers.get("http-referer").is_none());
    assert!(non_or_opts.headers.get("x-openrouter-title").is_none());
    assert_eq!(
        non_or_opts
            .headers
            .get("x-session-id")
            .and_then(|v| v.to_str().ok()),
        Some("ses_01A")
    );
    assert_eq!(
        non_or_opts
            .headers
            .get("x-custom")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );

    let non_or_override =
        provider().with_custom_headers(vec![("X-Session-Id".into(), "custom-sid".into())]);
    let non_or_override_opts =
        build_options_with_user(&non_or_override, Some("ses_01A"), &GateRetryPolicy::default());
    assert_eq!(
        non_or_override_opts
            .headers
            .get("x-session-id")
            .and_then(|v| v.to_str().ok()),
        Some("custom-sid")
    );
}

#[test]
fn openrouter_responses_omits_openai_only_params_and_gating_reasoning() {
    let mut p = ProviderConfig::responses(
        "https://openrouter.ai/api/v1",
        "sk-or-test",
        "baidu/ernie-5.5-flash-preview:free",
        None,
    );
    p.require_provider_parameters = true;
    p.responses_compat.send_include = true;
    p.responses_compat.supports_user = true;

    let with_reasoning = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        4096,
        Some("max".into()),
        Some("ses_01M8NYEJKE174P1G3QZKC2JZ8E".into()),
        true,
    );
    assert!(with_reasoning.extra_body.get("store").is_none());
    assert!(with_reasoning.extra_body.get("parallel_tool_calls").is_none());
    assert!(with_reasoning.extra_body.get("user").is_none());
    assert_eq!(
        with_reasoning.extra_body.get("session_id"),
        Some(&serde_json::json!("ses_01M8NYEJKE174P1G3QZKC2JZ8E"))
    );
    let r = with_reasoning
        .reasoning
        .as_ref()
        .expect("explicit reasoning effort must set reasoning config");
    assert_eq!(r.include_encrypted, None);
    assert_eq!(r.effort, Some(crate::ReasoningEffort::High));

    let without_reasoning = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        4096,
        None,
        Some("ses_01M8NYEJKE174P1G3QZKC2JZ8E".into()),
        true,
    );
    assert!(
        without_reasoning.reasoning.is_none(),
        "OpenRouter 非推理模型无 effort 时不得强注 reasoning"
    );

    let off_reasoning = build_request(
        &p,
        vec![WireMessage::user("hi")],
        None,
        4096,
        Some("none".into()),
        None,
        true,
    );
    assert!(off_reasoning.reasoning.is_none());
}
