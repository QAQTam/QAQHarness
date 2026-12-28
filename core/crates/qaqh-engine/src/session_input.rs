#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{BlockId, ContentRef, TurnId};
use qaqh_protocol::{
    BlockActor, BlockKind, BlockView, ImageRefView, InputPurpose,
    InterAgentView, SubagentTerminalView,
};

use crate::turn_engine::{QueuedTurnInput, TurnConfig};

pub use qaqh_protocol::InterAgentDelivery;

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
        root_session_id: qaqh_protocol::SessionId::new(envelope.root_session_id.clone())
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
        if let Some(blob) = &image.blob {
            match qaqh_config_schema::image_store::store_image_b64_as(
                &blob.hash.to_hex(),
                &image.data,
                &blob.mime_type,
            ) {
                Ok(()) => block_images.push(blob.clone()),
                Err(error) => {
                    log::error!("[loop] input image externalize failed: {error}")
                }
            }
            continue;
        }
        match qaqh_config_schema::image_store::store_image_b64(&image.data, &image.mime_type) {
            Ok(sha256) => {
                if let Ok(hash) = qaqh_protocol::ContentHash::from_hex(&sha256) {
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
    /// 已上传 blob 的原始身份。时间线必须引用它，不能改记 base64 文本的哈希。
    pub blob: Option<ImageRefView>,
}

pub(crate) fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::TurnId;

    #[test]
    fn uploaded_blob_keeps_raw_hash_on_the_user_block() {
        let dir = std::env::temp_dir().join(format!("qaqh-img-block-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp data dir");
        let _root = qaqh_config_schema::platform::push_data_root(&dir).expect("pin data root");
        let b64 = "aW1hZ2U=";
        let hash = qaqh_protocol::ContentHash::from_bytes([9u8; 32]);
        let blob = ImageRefView {
            hash,
            len: 5,
            mime_type: "image/png".into(),
        };
        let queued = queued_turn_input_from(
            &SessionTurnInput {
                text: "看图".into(),
                images: vec![InputImage {
                    data: b64.to_string(),
                    mime_type: "image/png".into(),
                    blob: Some(blob.clone()),
                }],
                ..SessionTurnInput::default()
            },
            crate::turn_engine::TurnConfig {
                context_window: 1024,
                auto_compact_threshold: 0.9,
            },
        );
        let turn = TurnId::new("turn_imgblob").expect("turn id");
        let block = owner_input_block(&turn, &queued);
        assert_eq!(block.images, vec![blob]);
        assert_eq!(
            qaqh_config_schema::image_store::load_image_b64(&hash.to_hex(), "image/png")
                .expect("model reload"),
            b64
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
