use qaqh_llm::{ChatRequest, ExternalRole, Message, MissingToolResultPolicy, NormalizeAction, NormalizeOptions, OrphanToolResultPolicy, ContentPart, Protocol, ProviderStateFormat, Reasoning, Role, ToolCall, normalize, normalize_with_options};
use serde_json::json;

#[test]
fn developer_and_custom_roles_are_downgraded() {
    let request = ChatRequest::new([
        Message::developer("system rules"),
        Message::custom("reviewer", "legacy message"),
        Message::user("hello"),
    ]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert_eq!(clean.system.as_deref(), Some("system rules"));
    assert_eq!(clean.messages.len(), 2);
    assert_eq!(clean.messages[0].role, ExternalRole::User);
    assert_eq!(clean.messages[1].role, ExternalRole::User);
    assert!(
        report
            .actions
            .contains(&NormalizeAction::DowngradedDeveloper)
    );
    assert!(
        report
            .actions
            .contains(&NormalizeAction::DowngradedCustomRole {
                role: "reviewer".to_string()
            })
    );
}

#[test]
fn missing_tool_result_is_synthesized_before_the_next_user_turn() {
    let request = ChatRequest::new([
        Message::assistant_with_tools("", [ToolCall::new("lookup", json!({"q": "rust"}))]),
        Message::user("continue"),
    ]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert_eq!(clean.messages.len(), 3);
    assert_eq!(clean.messages[0].role, ExternalRole::Assistant);
    assert_eq!(clean.messages[1].role, ExternalRole::Tool);
    assert_eq!(clean.messages[2].role, ExternalRole::User);
    assert!(
        report
            .actions
            .iter()
            .any(|action| matches!(action, NormalizeAction::AssignedToolCallId { .. }))
    );
    assert!(
        report
            .actions
            .iter()
            .any(|action| matches!(action, NormalizeAction::SynthesizedMissingToolResult { .. }))
    );

    let ContentPart::ToolResult {
        name,
        result,
        ..
    } = &clean.messages[1].parts[0]
    else {
        panic!("expected a tool result");
    };
    assert_eq!(name.as_deref(), Some("lookup"));
    assert!(!result.is_success());
    assert_eq!(result.text, "missing tool result");
}

#[test]
fn orphan_tool_result_is_dropped_by_default() {
    let request = ChatRequest::new([
        Message::user("hello"),
        Message::new(
            Role::Tool,
            vec![ContentPart::ToolResult {
                tool_use_id: String::new(),
                name: Some("lookup".to_string()),
                result: qaqh_tool_core::ToolOutputPayload::ok("unexpected"),
            }],
        ),
    ]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert_eq!(clean.messages.len(), 1);
    assert_eq!(clean.messages[0].role, ExternalRole::User);
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedOrphanToolResult { name } if name == "lookup"
    )));
}

#[test]
fn missing_tool_result_id_is_filled_from_the_tool_name() {
    let request = ChatRequest::new([
        Message::assistant_with_tools("", [ToolCall::new("lookup", json!({"q": "rust"}))]),
        Message::new(
            Role::Tool,
            vec![ContentPart::ToolResult {
                tool_use_id: String::new(),
                name: Some("lookup".to_string()),
                result: qaqh_tool_core::ToolOutputPayload::ok("result"),
            }],
        ),
    ]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();
    let ContentPart::ToolCall(call) = &clean.messages[0].parts[0] else {
        panic!("expected tool call");
    };
    let ContentPart::ToolResult { tool_use_id, .. } = &clean.messages[1].parts[0] else {
        panic!("expected tool result");
    };

    assert!(call.id.is_some());
    assert_eq!(call.id.as_deref(), Some(tool_use_id.as_str()));
    assert!(
        report
            .actions
            .iter()
            .any(|action| matches!(action, NormalizeAction::FilledToolResultId { .. }))
    );
}

#[test]
fn anthropic_merges_adjacent_user_messages() {
    let request = ChatRequest::new([
        Message::user("first"),
        Message::user("second"),
        Message::assistant("ok"),
    ]);

    let (clean, report) = normalize(&request, Protocol::AnthropicMessages).unwrap();

    assert_eq!(clean.messages.len(), 2);
    assert_eq!(clean.messages[0].role, ExternalRole::User);
    assert_eq!(clean.messages[0].parts.len(), 2);
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::MergedAdjacent {
            role: ExternalRole::User
        }
    )));
}

#[test]
fn explicit_policy_can_drop_unpaired_tool_calls() {
    let request = ChatRequest::new([
        Message::assistant_with_tools("answer", [ToolCall::new("lookup", json!({}))]),
        Message::user("continue"),
    ]);
    let options = NormalizeOptions {
        protocol: Protocol::OpenAiChat,
        developer_to_system: true,
        custom_to_user: true,
        orphan_tool_result: OrphanToolResultPolicy::Drop,
        missing_tool_result: MissingToolResultPolicy::DropToolCall,
        merge_adjacent_same_role: false,
        preserve_foreign_reasoning: false,
        system_placement: qaqh_llm::SystemPlacement::MergeIntoTop,
    };

    let (clean, report) = normalize_with_options(&request, options).unwrap();

    assert_eq!(clean.messages.len(), 2);
    assert_eq!(clean.messages[0].role, ExternalRole::Assistant);
    assert!(
        !clean.messages[0]
            .parts
            .iter()
            .any(|part| matches!(part, ContentPart::ToolCall(_)))
    );
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedUnpairedToolCall { name, .. } if name == "lookup"
    )));
}

#[test]
fn foreign_reasoning_state_is_dropped_at_the_protocol_boundary() {
    let request = ChatRequest::new([Message::new(
        Role::Assistant,
        vec![ContentPart::reasoning(
            Reasoning::text("private thinking").with_state(
                ProviderStateFormat::AnthropicMessages,
                json!({
                    "type": "thinking",
                    "thinking": "private thinking",
                    "signature": "anthropic-signature"
                }),
            ),
        )],
    )]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert!(clean.messages.is_empty());
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedForeignReasoning {
            format: ProviderStateFormat::AnthropicMessages,
            expected: ProviderStateFormat::OpenAiChat
        }
    )));
}

#[test]
fn reasoning_on_non_assistant_roles_is_not_promoted_to_user_text() {
    let request = ChatRequest::new([Message::new(
        Role::User,
        vec![
            ContentPart::reasoning(Reasoning::summary("not user content")),
            ContentPart::text("visible user content"),
        ],
    )]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert_eq!(
        clean.messages[0].parts,
        vec![ContentPart::text("visible user content")]
    );
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedReasoningFromNonAssistant {
            role: ExternalRole::User
        }
    )));
}

#[test]
fn provider_state_is_removed_from_foreign_tool_calls() {
    let request = ChatRequest::new([Message::new(
        Role::Assistant,
        vec![ContentPart::ToolCall(
            ToolCall::new("lookup", json!({"q": "rust"})).with_provider_state(
                ProviderStateFormat::GeminiGenerateContent,
                json!({"thoughtSignature": "gemini-only"}),
            ),
        )],
    )]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    let ContentPart::ToolCall(call) = &clean.messages[0].parts[0] else {
        panic!("expected tool call");
    };
    assert!(call.provider_state.is_none());
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedForeignToolState {
            format: ProviderStateFormat::GeminiGenerateContent,
            expected: ProviderStateFormat::OpenAiChat
        }
    )));
}

#[test]
fn provider_state_is_removed_from_foreign_text_without_losing_text() {
    let request = ChatRequest::new([Message::new(
        Role::Assistant,
        vec![ContentPart::text_with_provider_state(
            "visible answer",
            ProviderStateFormat::GeminiGenerateContent,
            json!({"text": "visible answer", "thoughtSignature": "gemini-only"}),
        )],
    )]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert_eq!(clean.messages[0].parts, vec![ContentPart::text("visible answer")]);
    assert!(report.actions.iter().any(|action| matches!(
        action,
        NormalizeAction::DroppedForeignTextState {
            format: ProviderStateFormat::GeminiGenerateContent,
            expected: ProviderStateFormat::OpenAiChat
        }
    )));
}

#[test]
fn custom_role_is_kept_out_of_the_wire_role_set() {
    let request = ChatRequest::new([Message::new(
        Role::Custom("planner".to_string()),
        vec![ContentPart::text("plan")],
    )]);

    let (clean, _) = normalize(&request, Protocol::GeminiGenerateContent).unwrap();

    assert_eq!(clean.messages[0].role, ExternalRole::User);
}

#[test]
fn system_placement_first_to_top_rest_in_place_keeps_later_injections() {
    use qaqh_llm::{ChatRequest, ExternalRole, Message, NormalizeOptions, ContentPart, Protocol, Role, SystemPlacement, normalize_with_options};
    let request = ChatRequest::new(vec![
        Message::system("base prompt"),
        Message::user("hi"),
        Message::new(Role::Developer, vec![ContentPart::text("skill body")]),
        Message::system("late catalog"),
    ]);
    let options = NormalizeOptions {
        system_placement: SystemPlacement::FirstToTopRestInPlace,
        ..NormalizeOptions::for_protocol(Protocol::OpenAiResponses)
    };
    let (normalized, _report) = normalize_with_options(&request, options).expect("normalize");
    assert_eq!(normalized.system.as_deref(), Some("base prompt"));
    let roles: Vec<ExternalRole> = normalized.messages.iter().map(|m| m.role.clone()).collect();
    assert_eq!(
        roles,
        vec![
            ExternalRole::User,
            ExternalRole::Developer,
            ExternalRole::System
        ]
    );
}

#[test]
fn system_placement_default_merges_everything_to_top() {
    use qaqh_llm::{ChatRequest, Message, NormalizeOptions, Protocol, normalize_with_options};
    let request = ChatRequest::new(vec![
        Message::system("base"),
        Message::user("hi"),
        Message::system("catalog"),
    ]);
    let options = NormalizeOptions::for_protocol(Protocol::OpenAiChat);
    let (normalized, _report) = normalize_with_options(&request, options).expect("normalize");
    assert_eq!(normalized.system.as_deref(), Some("base\n\ncatalog"));
    let roles: Vec<_> = normalized.messages.iter().map(|m| m.role.clone()).collect();
    assert_eq!(roles, vec![qaqh_llm::ExternalRole::User]);
}

#[test]
fn tool_parts_flattened_into_a_user_message_are_reported() {
    let request = ChatRequest::new([
        Message::user("hello"),
        Message::new(
            Role::User,
            vec![
                ContentPart::ToolResult {
                    tool_use_id: String::new(),
                    name: Some("lookup".to_string()),
                    result: qaqh_tool_core::ToolOutputPayload::ok("output"),
                },
                ContentPart::ToolCall(ToolCall::new("other", json!({})).with_id("call_9")),
            ],
        ),
    ]);

    let (clean, report) = normalize(&request, Protocol::OpenAiChat).unwrap();

    assert!(!report.is_clean());
    assert_eq!(report.stats().flattened_tool_result, 1);
    assert_eq!(report.stats().flattened_tool_call, 1);
    let reported = report.actions.iter().any(|a| {
        matches!(
            a,
            NormalizeAction::FlattenedToolResultIntoText { name } if name == "lookup"
        )
    });
    assert!(reported);
    let last = clean.messages.last().expect("message");
    assert_eq!(last.role, ExternalRole::User);
    assert!(matches!(last.parts[0], ContentPart::Text { .. }));
}

#[test]
fn drop_tool_call_does_not_leave_an_empty_assistant_message() {
    let request = ChatRequest::new([
        Message::user("hello"),
        Message::assistant_with_tools("", [ToolCall::new("lookup", json!({}))]),
    ]);
    let options = NormalizeOptions {
        missing_tool_result: MissingToolResultPolicy::DropToolCall,
        ..NormalizeOptions::for_protocol(Protocol::OpenAiChat)
    };

    let (clean, _) = normalize_with_options(&request, options).unwrap();

    let roles: Vec<_> = clean.messages.iter().map(|m| m.role.clone()).collect();
    assert_eq!(roles, vec![ExternalRole::User]);
}
