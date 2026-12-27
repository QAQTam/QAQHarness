#![cfg_attr(not(test), forbid(unsafe_code))]

use std::collections::HashMap;

use qaqh_protocol::ContentRef;
use qaqh_protocol::{BlockKind, BlockView, ImageRefView};
use qaqh_session::db::context_entries::{ActiveContext, ContentRefLink};
use qaqh_tool_core::model::{ContentPart, Message, Role};

use crate::handoff;
use crate::provider_job::ProviderRequestSpec;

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

pub(crate) fn collect_block_attachment_blob_hashes(block: &BlockView) -> Vec<String> {
    if block.kind != BlockKind::User {
        return Vec::new();
    }
    let mut hashes = Vec::new();
    for attachment in &block.attachments {
        if let ContentRef::Blob { hash, .. } = attachment {
            hashes.push(hash.to_hex());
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

pub(crate) fn user_message_from_block(
    session_id: &str,
    block: &BlockView,
    attachment_texts: &HashMap<String, String>,
) -> (Message, Vec<ContentRefLink>) {
    let text = match &block.content {
        ContentRef::Inline { text } => text.as_str(),
        other => {
            log::error!(
                "[loop] {} input block {} is not inline text ({other:?}); skip body (fail-closed)",
                session_id,
                block.block_id
            );
            ""
        }
    };
    let mut parts = Vec::new();
    let mut refs = Vec::new();
    if !text.is_empty() {
        parts.push(ContentPart::Text {
            text: text.to_string(),
            provider_state: None,
        });
    }
    for image in &block.images {
        let hex = image.hash.to_hex();
        refs.push(ContentRefLink::general(hex.clone()));
        parts.push(ContentPart::ImageRef {
            sha256: hex,
            mime_type: image.mime_type.clone(),
            bytes_len: image.len as usize,
        });
    }
    let mut remaining_attachment_budget = MAX_TURN_ATTACHMENTS_CONTEXT_BYTES;
    for attachment in &block.attachments {
        if remaining_attachment_budget == 0 {
            parts.push(ContentPart::Text {
                text: "<attachment truncated=\"true\">attachment budget exhausted</attachment>"
                    .to_string(),
                provider_state: None,
            });
            break;
        }
        match attachment {
            ContentRef::Inline { text } => {
                let (formatted, consumed) =
                    format_attachment_block("inline", text, remaining_attachment_budget);
                remaining_attachment_budget = remaining_attachment_budget.saturating_sub(consumed);
                parts.push(ContentPart::Text {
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
                let (formatted, consumed) =
                    format_attachment_block(&source, preview, remaining_attachment_budget);
                remaining_attachment_budget = remaining_attachment_budget.saturating_sub(consumed);
                parts.push(ContentPart::Text {
                    text: formatted,
                    provider_state: None,
                });
            }
            ContentRef::Blob { hash, .. } => {
                let hex = hash.to_hex();
                if let Some(text) = attachment_texts.get(&hex) {
                    refs.push(ContentRefLink::general(hex.clone()));
                    let source = format!("blob:{}", &hex[..hex.len().min(12)]);
                    let (formatted, consumed) =
                        format_attachment_block(&source, text, remaining_attachment_budget);
                    remaining_attachment_budget =
                        remaining_attachment_budget.saturating_sub(consumed);
                    parts.push(ContentPart::Text {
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
    let _name = is_widget_state(text).then(|| WIDGET_STATE_NAME.to_string());
    (
        Message {
            msg_id: None,
            role: Role::User,
            name: None,
            parts,
        },
        refs,
    )
}

pub(crate) fn hydrate_context_messages(session_id: &str, active: ActiveContext) -> Vec<Message> {
    qaqh_tool_fs::read_image::reset_images(session_id);
    let mut messages = Vec::with_capacity(
        active.messages.len() + usize::from(active.compaction.is_some()),
    );
    if let Some((_, compaction)) = active.compaction {
        messages.push(Message::system(format!(
            "[Compacted prior context summary]\n{}",
            compaction.summary
        )));
    }
    for mut message in active.messages {
        if message.role == Role::User {
            let mut hydrated = Vec::with_capacity(message.parts.len());
            for part in message.parts {
                match part {
                    ContentPart::ImageRef {
                        sha256,
                        mime_type,
                        bytes_len: _,
                    } => match qaqh_config_schema::image_store::load_image_b64(&sha256, &mime_type) {
                        Ok(data) => {
                            qaqh_tool_fs::read_image::register_image_ref(
                                session_id,
                                &mime_type,
                                &sha256,
                            );
                            hydrated.push(ContentPart::Image { mime_type, data });
                        }
                        Err(error) => {
                            log::error!(
                                "[loop] {} input image {} reload failed: {error} (fail-closed skip)",
                                session_id,
                                sha256
                            );
                        }
                    },
                    other => hydrated.push(other),
                }
            }
            message.parts = hydrated;
        }
        if !message.parts.is_empty() {
            messages.push(message);
        }
    }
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
        let block = BlockView {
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
        };
        let mut blobs = HashMap::new();
        blobs.insert(hash.to_hex(), oversized);

        let (message, refs) = user_message_from_block("s1", &block, &blobs);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].content_id, hash.to_hex());
        assert_eq!(message.parts.len(), 2);
        match &message.parts[0] {
            ContentPart::Text { text, .. } => {
                assert!(text.contains("source=\"blob:abababababab\""));
                assert!(text.contains("truncated=\"true\""));
                assert!(text.contains("你好世界"));
            }
            other => panic!("expected text part, got {other:?}"),
        }
        match &message.parts[1] {
            ContentPart::Text { text, .. } => {
                assert!(text.contains("source=\"inline\""));
                assert!(text.contains("inline-note"));
            }
            other => panic!("expected text part, got {other:?}"),
        }
    }

    #[test]
    fn compaction_watermark_summary_is_prepended_during_hydration() {
        let active = ActiveContext {
            compaction: Some((
                3,
                qaqh_session::db::context_entries::CompactionEntry {
                    covers_through_seq: 2,
                    blocks_compacted: 2,
                    summary: "prior work done".to_string(),
                },
            )),
            messages: vec![Message::user("next task")],
        };
        let hydrated = hydrate_context_messages("s1", active);
        assert_eq!(hydrated.len(), 2);
        assert_eq!(hydrated[0].role, Role::System);
        assert!(hydrated[0].text_content().contains("prior work done"));
        assert_eq!(hydrated[1].role, Role::User);
        assert_eq!(hydrated[1].text_content(), "next task");
    }
}
