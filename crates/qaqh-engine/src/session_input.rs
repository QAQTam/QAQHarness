#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_core_vocab::{BlockId, ContentRef, TurnId};
use qaqh_ringing_v3::{
    BlockActor, BlockKind, BlockView, ImageRefView, InputPurpose,
    InterAgentView, SubagentTerminalView,
};

use crate::turn_engine::{QueuedTurnInput, TurnConfig};

pub use qaqh_core_vocab::InterAgentDelivery;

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
