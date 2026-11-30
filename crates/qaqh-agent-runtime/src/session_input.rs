
use std::collections::HashMap;

use qaqh_core_vocab::{BlockId, ContentRef, TurnId};
use qaqh_ringing_v3::{
    BlockActor, BlockKind, BlockView, ImageRefView, InputPurpose,
    InterAgentView, SessionSnapshot, SubagentTerminalView,
};
use qaqh_types::{ContentBlock, Message};

use crate::handoff;
use crate::loop_sm::{QueuedTurnInput, TurnConfig};

pub(crate) const WIDGET_STATE_NAME: &str = "qaqh_widget_state";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InterAgentDelivery {
    Queue,
    #[default]
    Trigger,
    Interrupt,
    Steer,
    Interject,
}

impl InterAgentDelivery {

    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterAgentEnvelope {
    pub message_id: String,
    pub root_session_id: String,
    pub author: String,
    pub recipient: String,
    pub other_recipients: Vec<String>,
    pub task_id: Option<String>,
    pub reply_to: Option<String>,
    pub causation_id: Option<String>,
    pub delivery: InterAgentDelivery,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SessionTurnInput {
    pub text: String,

    pub images: Vec<InputImage>,

    pub attachments: Vec<ContentRef>,

    pub message_id: Option<String>,
    pub input_purpose: InputPurpose,

    pub as_system: bool,

    pub inter_agent: Option<InterAgentEnvelope>,

    pub subagent_terminal: Option<SubagentTerminalView>,

    pub widget_context: Option<serde_json::Value>,
}

impl Default for SessionTurnInput {
    fn default() -> Self {
        Self {
            text: String::new(),
            images: Vec::new(),
            attachments: Vec::new(),
            message_id: None,
            input_purpose: InputPurpose::TriggerTurn,
            as_system: false,
            inter_agent: None,
            subagent_terminal: None,
            widget_context: None,
        }
    }
}

fn inter_agent_view(envelope: &InterAgentEnvelope) -> InterAgentView {
    InterAgentView {
        message_id: envelope.message_id.clone(),
        root_session_id: qaqh_core_vocab::SessionId::new(envelope.root_session_id.clone())
            .expect("root session id is command-supplied non-empty text"),
        author: envelope.author.clone(),
        recipient: envelope.recipient.clone(),
        other_recipients: envelope.other_recipients.clone(),
        task_id: envelope.task_id.clone(),
        reply_to: envelope.reply_to.clone(),
        created_at_ms: envelope.created_at_ms.max(0) as u64,
    }
}

pub(crate) fn queued_turn_input_from(
    input: &SessionTurnInput,
    turn_config: TurnConfig,
) -> QueuedTurnInput {
    QueuedTurnInput {
        text: input.text.clone(),
        message_id: input.message_id.clone(),
        as_system: input.as_system,
        purpose: input.input_purpose,
        widget_context: input.widget_context.clone(),
        images: input.images.clone(),
        attachments: input.attachments.clone(),
        inter_agent: input.inter_agent.clone(),
        subagent_terminal: input.subagent_terminal.clone(),
        turn_config,
    }
}

pub(crate) fn owner_input_block(turn_id: &TurnId, input: &QueuedTurnInput) -> BlockView {
    let as_system = input.as_system;
    let mut block_images = Vec::new();
    for image in &input.images {
        let image: &InputImage = image;
        match qaqh_types::image_store::store_image_b64(&image.data, &image.mime_type) {
            Ok(sha256) => {
                if let Ok(hash) = qaqh_core_vocab::ContentHash::from_hex(&sha256) {
                    block_images.push(ImageRefView {
                        hash,
                        len: image.data.len() as u64,
                        mime_type: image.mime_type.clone(),
                    });
                } else {
                    log::error!("[loop] input image hash invalid: {sha256}");
                }
            }
            Err(error) => log::error!("[loop] input image externalize failed: {error}"),
        }
    }
    let attachments = input.attachments.clone();
    BlockView {
        block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
            .expect("block id is kernel-generated ulid text"),
        turn_id: Some(turn_id.clone()),
        ord: 0,
        kind: BlockKind::User,
        content: ContentRef::Inline {
            text: input.text.clone(),
        },
        tool_call_id: None,
        created_at_ms: unix_now_ms().max(0) as u64,
        actor: Some(if as_system {
            BlockActor::System
        } else {
            BlockActor::User
        }),
        purpose: Some(input.purpose.clone()),
        model: None,
        usage: None,
        generated_ms: None,
        images: block_images,
        attachments,
        inter_agent: input.inter_agent.as_ref().map(inter_agent_view),
        subagent_terminal: input.subagent_terminal.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputImage {
    pub data: String,
    pub mime_type: String,
}

pub(crate) fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn assemble_messages(session_id: &str, snapshot: &SessionSnapshot) -> Vec<Message> {
    assemble_messages_with_opaque(session_id, snapshot, &HashMap::new())
}

pub(crate) fn assemble_messages_with_opaque(
    session_id: &str,
    snapshot: &SessionSnapshot,
    opaque_by_block: &HashMap<String, Vec<serde_json::Value>>,
) -> Vec<Message> {

    qaqh_workspace::read_image::reset_images(session_id);
    let tools_by_id: HashMap<String, &qaqh_ringing_v3::ToolCallView> = snapshot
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
                    content_blocks.push(ContentBlock::Text { text: text.clone() });
                }
                for image in &block.images {
                    match qaqh_types::image_store::load_image_b64(
                        &image.hash.to_hex(),
                        &image.mime_type,
                    ) {
                        Ok(data) => {
                            qaqh_workspace::read_image::register_image_ref(
                                session_id,
                                &image.mime_type,
                                &image.hash.to_hex(),
                            );
                            content_blocks.push(ContentBlock::Image {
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
                if !content_blocks.is_empty() {

                    let name = text.starts_with("<widget-state>")
                        .then(|| WIDGET_STATE_NAME.to_string());
                    messages.push(Message {
                        msg_id: None,
                        role: "user".into(),
                        name,
                        content: content_blocks,
                    });
                }
            }
            BlockKind::Answer | BlockKind::Reasoning | BlockKind::ToolCall => {
                let message = group.get_or_insert_with(crate::session_persist::empty_assistant);
                if let Some(items) = opaque_by_block.get(block.block_id.as_str()) {
                    for item in items {
                        message.content.push(ContentBlock::ResponseOutputItem {
                            item: item.clone(),
                        });
                    }
                }
                if let ContentRef::Inline { text } = &block.content
                    && !text.is_empty()
                {
                    match block.kind {
                        BlockKind::Reasoning => {
                            message.content.push(ContentBlock::Reasoning {
                                reasoning: text.clone(),
                                kind: None,
                            });
                        }

                        _ => message.content.push(ContentBlock::Text { text: text.clone() }),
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
                    message.content.push(ContentBlock::ToolUse {
                        id: call_id.as_str().to_string(),
                        name,
                        input,
                    });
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
                    .map(|tool| matches!(tool.status, qaqh_ringing_v3::ToolCallStatus::Succeeded))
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
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn flush_assistant(messages: &mut Vec<Message>, group: Option<Message>) {
    if let Some(message) = group
        && !message.content.is_empty()
    {
        messages.push(message);
    }
}

pub(crate) fn fold_tool_results(messages: &mut [Message]) -> usize {
    let mut folded = 0usize;
    for message in messages.iter_mut() {
        for block in &mut message.content {
            if let ContentBlock::ToolResult { result, .. } = block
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
    let mut content = vec![ContentBlock::ToolResult {
        tool_use_id: call_id.to_string(),
        result: qaqh_workspace::execution::wire_tool_result(text, ok),
    }];

    for image in images {
        content.push(ContentBlock::ImageRef {
            sha256: image.hash.to_hex(),
            mime_type: image.mime_type.clone(),
            bytes_len: image.len as usize,
        });
    }
    Message {
        msg_id: None,
        role: "tool".into(),
        name: None,
        content,
    }
}
