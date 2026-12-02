use qaqh_llm::{ChatRequest, Message, NativeToolCall, NativeToolCompletion, NativeToolKind, NativeToolPayload, ContentPart, Protocol, Role, normalize};

fn call() -> NativeToolCall {
    NativeToolCall {
        kind: NativeToolKind::Custom,
        namespace: Some("functions".into()),
        name: "apply_patch".into(),
        call_id: "call_1".into(),
        item_id: Some("ctc_1".into()),
        payload: NativeToolPayload::RawText("*** Begin Patch\n+你好\n*** End Patch\n".into()),
        completion: NativeToolCompletion::Completed,
        provider_state: None,
    }
}

fn tool_result_message(call_id: Option<&str>, name: &str, text: &str) -> Message {
    Message::new(
        Role::Tool,
        vec![ContentPart::ToolResult {
            tool_use_id: call_id.unwrap_or_default().to_string(),
            name: Some(name.to_string()),
            result: qaqh_tool_core::ToolOutputPayload::ok(text),
        }],
    )
}

#[test]
fn native_calls_pair_only_by_real_call_id_and_cannot_cross_wires() {
    let assistant = Message::new(Role::Assistant, vec![ContentPart::NativeToolCall(call())]);
    let result = tool_result_message(Some("call_1"), "apply_patch", "ok");
    let request = ChatRequest::new([assistant.clone(), result]);
    let (normalized, _) = normalize(&request, Protocol::OpenAiResponses).unwrap();
    assert!(
        normalized
            .messages
            .iter()
            .any(|m| matches!(m.parts.first(), Some(ContentPart::NativeToolCall(_))))
    );
    for protocol in [
        Protocol::OpenAiChat,
        Protocol::AnthropicMessages,
        Protocol::GeminiGenerateContent,
    ] {
        assert!(normalize(&request, protocol).is_err());
    }
    let missing_id = tool_result_message(None, "apply_patch", "ok");
    assert!(
        normalize(
            &ChatRequest::new([assistant.clone(), missing_id]),
            Protocol::OpenAiResponses
        )
        .is_err()
    );
    assert!(normalize(&ChatRequest::new([assistant]), Protocol::OpenAiResponses).is_err());
}

#[test]
fn native_calls_on_user_role_are_rejected_with_explicit_options() {
    use qaqh_llm::{NormalizeOptions, normalize_with_options};
    let request = ChatRequest::new([Message::new(Role::User, vec![ContentPart::NativeToolCall(call())])]);
    assert!(
        normalize_with_options(
            &request,
            NormalizeOptions::for_protocol(Protocol::OpenAiResponses)
        )
        .is_err()
    );
}

#[test]
fn opaque_client_calls_are_rejected_even_when_a_typed_call_exists() {
    use qaqh_llm::{ProviderState, ProviderStateFormat, ServerItem};
    use serde_json::json;

    for kind in [
        "function_call",
        "custom_tool_call",
        "function_call_output",
        "custom_tool_call_output",
    ] {
        let raw = ContentPart::ServerItem(ServerItem::new(ProviderState::new(
            ProviderStateFormat::OpenAiResponses,
            json!({"type": kind, "call_id": "call_1", "name": "apply_patch"}),
        )));
        for parts in [vec![raw.clone()], vec![ContentPart::NativeToolCall(call()), raw]] {
            let request = ChatRequest::new([Message::new(Role::Assistant, parts)]);
            assert!(normalize(&request, Protocol::OpenAiResponses).is_err());
        }
    }
}

#[test]
fn mixed_legacy_and_native_calls_pair_by_id_without_relabeling() {
    use qaqh_llm::ToolCall;
    let legacy =
        ToolCall::new("apply_patch", serde_json::json!({"patch": "old"})).with_id("legacy_1");
    let request = ChatRequest::new([
        Message::new(
            Role::Assistant,
            vec![ContentPart::ToolCall(legacy), ContentPart::NativeToolCall(call())],
        ),
        Message::new(
            Role::Tool,
            vec![
                ContentPart::ToolResult {
                    tool_use_id: "call_1".to_string(),
                    name: Some("apply_patch".to_string()),
                    result: qaqh_tool_core::ToolOutputPayload::ok("denied"),
                },
                ContentPart::ToolResult {
                    tool_use_id: "legacy_1".to_string(),
                    name: Some("apply_patch".to_string()),
                    result: qaqh_tool_core::ToolOutputPayload::ok("ok"),
                },
            ],
        ),
    ]);
    let (normalized, _) = normalize(&request, Protocol::OpenAiResponses).unwrap();
    assert!(matches!(normalized.messages[0].parts[0], ContentPart::ToolCall(_)));
    assert!(matches!(
        normalized.messages[0].parts[1],
        ContentPart::NativeToolCall(_)
    ));
    assert!(
        matches!(&normalized.messages[1].parts[0], ContentPart::ToolResult { tool_use_id, result, .. } if tool_use_id == "call_1" && result.text == "denied")
    );
    assert!(
        matches!(&normalized.messages[1].parts[1], ContentPart::ToolResult { tool_use_id, result, .. } if tool_use_id == "legacy_1" && result.text == "ok")
    );
}
