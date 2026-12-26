#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;

use qaqh_protocol::ContentRef;
use qaqh_protocol::{BlockKind, ImageRefView, SessionSnapshot};
use qaqh_llm::{ContentPart, Message};

use crate::handoff;
use crate::provider_job::ProviderRequestSpec;
use qaqh_llm::Role;

pub(crate) const WIDGET_STATE_NAME: &str = "qaqh_widget_state";

pub(crate) const MISSING_HANDOFF_CODE: &str = handoff::ERR_MISSING_DOC;

pub(crate) fn pressure_threshold_pct(auto_compact_threshold: f64) -> Option<u16> {
    handoff::threshold_pct(auto_compact_threshold)
}

pub(crate) fn pressure_reminder(folded: usize, usage: crate::context_usage::ContextUsage, threshold_pct: u16) -> String {
    handoff::forced_reminder(folded, usage, threshold_pct)
}

pub(crate) fn is_context_overflow(text: &str) -> bool {
    handoff::is_context_overflow(text)
}

pub(crate) fn context_pressure(
    context: Option<&crate::context_usage::ContextUsage>,
    auto_compact_threshold: f64,
    folded_this_turn: bool,
) -> crate::turn_engine::input::ContextPressure {
    use crate::turn_engine::input::ContextPressure;
    let Some(threshold_pct) = pressure_threshold_pct(auto_compact_threshold) else {
        return ContextPressure::Normal;
    };
    let Some(context) = context else {
        return ContextPressure::Normal;
    };
    if u16::from(context.used_pct()) < threshold_pct {
        return ContextPressure::Normal;
    }
    if folded_this_turn {
        return ContextPressure::Exhausted {
            code: MISSING_HANDOFF_CODE.to_string(),
            message: format!(
                "Context usage reached {}% ({} / {} tokens) after folding, \
                 and the model still did not call `handoff`; turn terminated.",
                context.used_pct(),
                context.used_tokens,
                context.window_tokens
            ),
        };
    }
    ContextPressure::Fold
}

pub(crate) fn widget_state_text(payload: &str) -> String {
    format!("<widget-state>\n{payload}\n</widget-state>")
}

pub(crate) fn is_widget_state(text: &str) -> bool {
    text.starts_with("<widget-state>")
}

pub(crate) fn system_prompt_message(
    spec: &ProviderRequestSpec,
    cwd: &std::path::Path,
    session_id: &str,
) -> Message {
    Message {
        msg_id: None,
        role: Role::System,
        name: None,
        parts: vec![ContentPart::Text { text: crate::session_agent::prompt::system_prompt(spec, cwd, session_id), provider_state: None }],
    }
    }

pub(crate) fn hook_context_messages(contexts: &[String]) -> Vec<Message> {
    contexts
        .iter()
        .map(|context| Message {
            msg_id: None,
            role: Role::User,
            name: None,
    parts: vec![ContentPart::Text { text: format!("[hooks] {context}"), provider_state: None }],
})
        .collect()
        }

pub(crate) const MAX_ATTACHMENT_CONTEXT_BYTES: usize = 128 * 1024;
pub(crate) const MAX_TURN_ATTACHMENTS_CONTEXT_BYTES: usize = 256 * 1024;

pub(crate) fn collect_attachment_blob_hashes(snapshot: &SessionSnapshot) -> Vec<String> {
    let mut hashes = Vec::new();
    for block in &snapshot.tail_blocks {
        if block.kind != BlockKind::User {
            continue;
        }
        for attachment in &block.attachments {
            if let ContentRef::Blob { hash, .. } = attachment {
                hashes.push(hash.to_hex());
            }
        }
    }
    hashes
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

fn format_attachment_block(source: &str, text: &str, remaining_budget: usize) -> (String, usize) {
    let cap = remaining_budget.min(MAX_ATTACHMENT_CONTEXT_BYTES);
    let (slice, truncated) = truncate_utf8_bytes(text, cap);
    let formatted = if truncated {
        format!("<attachment source=\"{source}\" truncated=\"true\">\n{slice}\n... [truncated]\n</attachment>")
    } else {
        format!("<attachment source=\"{source}\">\n{slice}\n</attachment>")
    };
    (formatted, slice.len())
}

#[cfg(test)]
pub(crate) fn assemble_messages_with_opaque(
    session_id: &str,
    snapshot: &SessionSnapshot,
    opaque_by_block: &HashMap<String, Vec<serde_json::Value>>,
) -> Vec<Message> {
    assemble_messages_with_resources(session_id, snapshot, opaque_by_block, &HashMap::new())
}

pub(crate) fn assemble_messages_with_resources(
    session_id: &str,
    snapshot: &SessionSnapshot,
    opaque_by_block: &HashMap<String, Vec<serde_json::Value>>,
    attachment_texts: &HashMap<String, String>,
) -> Vec<Message> {

    qaqh_tools::workspace::read_image::reset_images(session_id);
    let tools_by_id: HashMap<String, &qaqh_protocol::ToolCallView> = snapshot
        .tool_calls
        .iter()
        .map(|tool| (tool.tool_call_id.as_str().to_string(), tool))
        .collect();
    let mut messages: Vec<Message> = Vec::new();
    let mut group: Option<Message> = None;
    for block in &snapshot.tail_blocks {
        match block.kind {
            BlockKind::User => {
                flush_assistant(&mut messages, group.take());
                let ContentRef::Inline { text } = &block.content else {
                    log::error!(
                        "[loop] {} input block {} is not inline text; skip (fail-closed)",
                        session_id,
                        block.block_id
                    );
                    continue;
                };
                let mut content_blocks = Vec::new();
                if !text.is_empty() {
                    content_blocks.push(ContentPart::Text { text: text.clone(), provider_state: None });
                }
                for image in &block.images {
                    match qaqh_config_schema::image_store::load_image_b64(
                        &image.hash.to_hex(),
                        &image.mime_type,
                    ) {
                        Ok(data) => {
                            qaqh_tools::workspace::read_image::register_image_ref(
                                session_id,
                                &image.mime_type,
                                &image.hash.to_hex(),
                            );
                            content_blocks.push(ContentPart::Image {
                                mime_type: image.mime_type.clone(),
                                data,
                            });
                        }
                        Err(error) => {
                            log::error!(
                                "[loop] {} input image {} reload failed: {error} (fail-closed skip)",
                                session_id,
                                image.hash
                            );
                        }
                    }
                }
                let mut remaining_attachment_budget = MAX_TURN_ATTACHMENTS_CONTEXT_BYTES;
                for attachment in &block.attachments {
                    if remaining_attachment_budget == 0 {
                        content_blocks.push(ContentPart::Text {
                            text: "<attachment truncated=\"true\">attachment budget exhausted</attachment>"
                                .to_string(),
                            provider_state: None,
                        });
                        break;
                    }
                    match attachment {
                        ContentRef::Inline { text } => {
                            let (formatted, consumed) = format_attachment_block(
                                "inline",
                                text,
                                remaining_attachment_budget,
                            );
                            remaining_attachment_budget =
                                remaining_attachment_budget.saturating_sub(consumed);
                            content_blocks.push(ContentPart::Text {
                                text: formatted,
                                provider_state: None,
                            });
                        }
                        ContentRef::Windowed {
                            preview,
                            total_bytes,
                            ..
                        } => {
                            let source = format!("windowed:{total_bytes}B");
                            let (formatted, consumed) = format_attachment_block(
                                &source,
                                preview,
                                remaining_attachment_budget,
                            );
                            remaining_attachment_budget =
                                remaining_attachment_budget.saturating_sub(consumed);
                            content_blocks.push(ContentPart::Text {
                                text: formatted,
                                provider_state: None,
                            });
                        }
                        ContentRef::Blob { hash, .. } => {
                            let hex = hash.to_hex();
                            if let Some(text) = attachment_texts.get(&hex) {
                                let source = format!("blob:{}", &hex[..hex.len().min(12)]);
                                let (formatted, consumed) = format_attachment_block(
                                    &source,
                                    text,
                                    remaining_attachment_budget,
                                );
                                remaining_attachment_budget =
                                    remaining_attachment_budget.saturating_sub(consumed);
                                content_blocks.push(ContentPart::Text {
                                    text: formatted,
                                    provider_state: None,
                                });
                            } else {
                                log::error!(
                                    "[loop] {} input attachment {} reload failed (fail-closed skip)",
                                    session_id,
                                    hex
                                );
                            }
                        }
                    }
                }
                if !content_blocks.is_empty() {

                    let _name = is_widget_state(text).then(|| WIDGET_STATE_NAME.to_string());
                    messages.push(Message {
                        msg_id: None,
                        role: Role::User,
                        name: None,
    parts: content_blocks,
});
                }
            }
            BlockKind::Answer | BlockKind::Reasoning | BlockKind::ToolCall => {
                let message = group.get_or_insert_with(crate::session_persist::empty_assistant);
                if let Some(items) = opaque_by_block.get(block.block_id.as_str()) {
                    for item in items {
                        message.parts.push(ContentPart::ServerItem(qaqh_llm::ServerItem::responses(item.clone())));
                    }
                }
                if let ContentRef::Inline { text } = &block.content
                    && !text.is_empty()
                {
                    match block.kind {
                        BlockKind::Reasoning => {
                            message.parts.push(ContentPart::reasoning_with_kind(text.clone(), None));
                        }

                        _ => message.parts.push(ContentPart::Text { text: text.clone(), provider_state: None }),
                    }
                }
                if let Some(call_id) = &block.tool_call_id {

                    let (name, args) = tools_by_id
                        .get(call_id.as_str())
                        .map(|tool| (tool.tool_name.clone(), tool.args.clone()))
                        .unwrap_or_default();
                    let input = match args {
                        Some(ContentRef::Inline { text }) => serde_json::from_str(&text)
                            .unwrap_or(serde_json::Value::Null),
                        Some(_) => {
                            log::error!(
                                "[loop] {} tool call {} args are not inline; model sees null input (fail-closed)",
                                session_id,
                                call_id
                            );
                            serde_json::Value::Null
                        }
                        None => serde_json::Value::Null,
                    };
                    message.parts.push(ContentPart::tool_use(call_id.as_str(), name, input));
                }
            }
            BlockKind::ToolResult => {
                flush_assistant(&mut messages, group.take());
                let Some(call_id) = &block.tool_call_id else {
                    log::error!(
                        "[loop] {} tool result block {} has no call id; skip (fail-closed)",
                        session_id,
                        block.block_id
                    );
                    continue;
                };

                let ok = tools_by_id
                    .get(call_id.as_str())
                    .map(|tool| matches!(tool.status, qaqh_protocol::ToolCallStatus::Succeeded))
                    .unwrap_or(false);
                let text = match &block.content {
                    ContentRef::Inline { text } => text.clone(),
                    other => {
                        log::error!(
                            "[loop] {} tool result for {call_id} is {other:?}; model sees empty output (fail-closed)",
                            session_id
                        );
                        String::new()
                    }
                };

                messages.push(tool_result_message(call_id.as_str(), &text, ok, &block.images));
            }

            BlockKind::System => {
                flush_assistant(&mut messages, group.take());
            }
        }
    }
    flush_assistant(&mut messages, group.take());
    messages
                    }

pub(crate) fn assistant_text(message: &Message) -> String {
    message
        .parts
        .iter()
        .filter_map(|block| match block {
            ContentPart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn flush_assistant(messages: &mut Vec<Message>, group: Option<Message>) {
    if let Some(message) = group
        && !message.parts.is_empty()
    {
        messages.push(message);
    }
}

pub(crate) fn fold_tool_results(messages: &mut [Message]) -> usize {
    let mut folded = 0usize;
    for message in messages.iter_mut() {
        for block in &mut message.parts {
            if let ContentPart::ToolResult { result, .. } = block
                && result.model_text() != handoff::FOLD_NOTE
            {
                let truncated =
                    result.model_text().chars().count() > handoff::FOLD_NOTE.chars().count();
                result.set_model_projection(handoff::FOLD_NOTE.to_string(), truncated);
                folded += 1;
            }
        }
    }
    folded
}

pub(crate) fn tool_result_message(
    call_id: &str,
    text: &str,
    ok: bool,
    images: &[ImageRefView],
) -> Message {
    let mut content = vec![ContentPart::ToolResult {
        tool_use_id: call_id.to_string(),
        name: None,
        result: qaqh_tools::workspace::execution::wire_tool_result(text, ok),
    }];

    for image in images {
        content.push(ContentPart::ImageRef {
            sha256: image.hash.to_hex(),
            mime_type: image.mime_type.clone(),
            bytes_len: image.len as usize,
        });
    }
    Message {
        msg_id: None,
        role: Role::Tool,
        name: None,
        parts: content,
    }
    }

#[cfg(test)]
pub(crate) fn assemble_messages(session_id: &str, snapshot: &SessionSnapshot) -> Vec<Message> {
    assemble_messages_with_opaque(session_id, snapshot, &HashMap::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn_engine::input::ContextPressure;

    #[test]
    fn context_pressure_policy_folds_then_dead_ends_with_missing_handoff_code() {
        let usage = crate::context_usage::ContextUsage::new(900, 1000).expect("usage");
        assert_eq!(context_pressure(None, 0.8, false), ContextPressure::Normal);
        assert_eq!(context_pressure(Some(&usage), 0.0, false), ContextPressure::Normal);
        let under = crate::context_usage::ContextUsage::new(700, 1000).expect("usage");
        assert_eq!(context_pressure(Some(&under), 0.8, false), ContextPressure::Normal);
        assert_eq!(context_pressure(Some(&usage), 0.8, false), ContextPressure::Fold);
        let ContextPressure::Exhausted { code, message } = context_pressure(Some(&usage), 0.8, true) else {
            panic!("折叠后仍压线必须判死");
        };
        assert_eq!(code, MISSING_HANDOFF_CODE);
        assert!(message.contains("handoff"), "判死文案必须点名 handoff 缺失: {message}");
        assert!(message.contains("90%"), "判死文案必须携带真实占用: {message}");
    }

    #[test]
    fn user_attachments_are_injected_with_utf8_safe_truncation_and_budget() {
        use qaqh_protocol::{BlockId, BlockView, ContentHash};

        let hash = ContentHash::from_bytes([0xab; 32]);
        let oversized = "你好世界".repeat(20_000);
        let snapshot = SessionSnapshot {
            session_id: qaqh_protocol::SessionId::new("s1").expect("session id"),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            settings_revision: 0,
            model_selection: None,
            activity: qaqh_protocol::ActivityState::Idle,
            timeline_epoch: 0,
            seq: 0,
            turns: Vec::new(),
            tail_blocks: vec![BlockView {
                block_id: BlockId::new("blk-attach-1").expect("block id"),
                turn_id: None,
                ord: 1,
                kind: BlockKind::User,
                content: ContentRef::Inline {
                    text: String::new(),
                },
                tool_call_id: None,
                created_at_ms: 0,
                actor: Some(qaqh_protocol::BlockActor::User),
                purpose: Some(qaqh_protocol::InputPurpose::TriggerTurn),
                model: None,
                usage: None,
                generated_ms: None,
                images: Vec::new(),
                attachments: vec![
                    ContentRef::Blob {
                        hash,
                        len: oversized.len() as u64,
                    },
                    ContentRef::Inline {
                        text: "inline-note".to_string(),
                    },
                ],
                inter_agent: None,
                subagent_terminal: None,
            }],
            tool_calls: Vec::new(),
            pending_interactions: Vec::new(),
            exec_sessions: Vec::new(),
            subagents: Vec::new(),
            goal: None,
            pinned_compaction: None,
            tool_mode: qaqh_protocol::ToolMode::Standard,
            custom_tools: Vec::new(),
            handoff_from: None,
            created_at_ms: 0,
            surfaces: Vec::new(),
            backend: qaqh_protocol::MemberBackend::NativeSession,
            acp_options: None,
        };
        let mut blobs = HashMap::new();
        blobs.insert(hash.to_hex(), oversized);

        let messages =
            assemble_messages_with_resources("s1", &snapshot, &HashMap::new(), &blobs);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].parts.len(), 2);
        match &messages[0].parts[0] {
            ContentPart::Text { text, .. } => {
                assert!(text.contains("source=\"blob:abababababab\""));
                assert!(text.contains("truncated=\"true\""));
                assert!(text.contains("你好世界"));
            }
            other => panic!("expected text part, got {other:?}"),
        }
        match &messages[0].parts[1] {
            ContentPart::Text { text, .. } => {
                assert!(text.contains("source=\"inline\""));
                assert!(text.contains("inline-note"));
            }
            other => panic!("expected text part, got {other:?}"),
        }
    }
}
