//! 命令层映射与模型上下文组装（自 `session_loop.rs` 拆出的纯数据/纯投影层）。
//!
//! 职责边界：
//! - [`SessionTurnInput`]（进程内会话输入载荷，原生 Rust 强类型）→ 状态机
//!   纯数据输入 [`QueuedTurnInput`] 的映射单点；v4.12 P6-2 起不再经 V2 JSON
//!   词表往返（旧 V2 命令层消息类型已随 V2 契约 crate 物理拆除）；
//! - 从会话快照组装 provider 消息流（分组规则与 Fail-Closed 语义与 v4.9
//!   `assemble_context` 一致）；
//! - 工具结果消息构造与折叠助手（模型投影口径）。

use std::collections::HashMap;

use qaqh_core_vocab::{BlockId, ContentRef, TurnId};
use qaqh_ringing_v3::{
    BlockActor, BlockKind, BlockView, ImageRefView, InputPurpose,
    InterAgentView, SessionSnapshot, SubagentTerminalView,
};
use qaqh_types::{ContentBlock, Message};

use crate::handoff;
use crate::loop_sm::{QueuedTurnInput, TurnConfig};

/// widget 快照在模型消息上的提醒通道 name；wire 投影不消费，stale 边界据此跳过。
pub(crate) const WIDGET_STATE_NAME: &str = "qaqh_widget_state";

/// 代理间投递方式（v4.10 P5-1 本地词表,自旧 ringing-contract fact 下放;
/// 形状与旧契约一比一,消费方 `qaqh-runtime` 的迁移是机械替换）。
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
    /// 空闲态是否允许直接开新回合(Trigger/Interrupt)。
    pub const fn triggers_idle_turn(self) -> bool {
        matches!(self, Self::Trigger | Self::Interrupt)
    }

    /// 是否打断运行中的回合(Interrupt)。
    pub const fn interrupts_turn(self) -> bool {
        matches!(self, Self::Interrupt)
    }
}

/// 跨代理通信信封（v4.10 P5-1 本地同形镜像,自旧 ringing-contract commands
/// 下放;`TurnTerminalNotice.trigger` 与落库 `InterAgentView` 的本地来源）。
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

// ── 进程内会话输入载荷（v4.12 P6-2：原生 Rust 强类型，零 V2 JSON 词表） ──────

/// 发往单个会话的输入载荷。
///
/// 只保留 `session_loop` / `session_input` / `registry::messaging` 真实读取的
/// 字段，且全部是原生 Rust 类型：旧 V2 命令层消息的 serde tag 面
/// （`InputPurpose` 字符串值、`SubagentTerminalKind` 字符串值、`sha256:` 透明
/// 串附件引用、旧 inter-agent 信封镜像）都在构造点就地收敛，本结构体不再承载
/// 任何线缆形状。
#[derive(Debug, Clone)]
pub struct SessionTurnInput {
    pub text: String,
    /// 上传图（base64 原始字节投影；内容寻址外置在驱动器执行点落盘）。
    pub images: Vec<InputImage>,
    /// 会话附件引用（已解析为内容寻址 Blob；长度引用里不带，落 0）。
    pub attachments: Vec<ContentRef>,
    /// 稳定消息身份（`None` = 驱动器生成 `input_{ulid}`）。
    pub message_id: Option<String>,
    pub input_purpose: InputPurpose,
    /// 可信边界系统输入（goal 续跑/交接文档等）；永不来自公共 JSON。
    pub as_system: bool,
    /// 跨代理信封（队列/触发语义由驱动器消费）。
    pub inter_agent: Option<InterAgentEnvelope>,
    /// 子代理终态通知（自动唤醒回合）。
    pub subagent_terminal: Option<SubagentTerminalView>,
    /// widget-directive §4：随输入到达的 modelContent 快照（已序列化值形态，
    /// 与 [`QueuedTurnInput::widget_context`] 同型，避免二次编解码漂移）。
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

/// 本地信封 → V3 wire 视图(`delivery`/`causation_id` 是投递语义,不入 wire)。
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

/// 会话输入载荷 → 状态机纯数据输入（控制面 send_input / 驱动器排水共用）。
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

/// 输入块构造：随输入上传的图在此外置落盘（内容寻址），块只带引用。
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

/// 上传图的纯数据投影(命令层 ImageBlock 的字段访问映射;不在本 crate
/// 引回旧契约类型路径)。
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

// ── 模型上下文组装 ────────────────────────────────────────────────────────

/// 从 SQLite blocks/turns 快照组装 provider 消息流。
///
/// 分组规则:相邻 Answer/Reasoning/ToolCall 块归并为一条 assistant 消息,
/// User/ToolResult/System 是边界。工具名/参数从快照的 tool_calls 取。
///
/// Fail-Closed:`content` 只处理 `Inline{text}`,`Blob`/`Windowed` 记
/// error 后跳过(严禁静默降级成"看起来正常"的空历史);图片经
/// `image_store` 按哈希读回,读不到同样记 error 跳过。
pub(crate) fn assemble_messages(session_id: &str, snapshot: &SessionSnapshot) -> Vec<Message> {
    // 重建上传图片注册表（read_image(image_index) 的真相源）。注册表是
    // 进程本地的（空闲卸载/resume 清空），按 timeline 输入序全量重建，
    // 保证索引与 gate 投影的 [Image #N] 编号对齐；字节落盘内容寻址幂等。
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
                    // 模型面统一 user：BlockActor 是落库/UI/审计口径
                    // （System 通知仍是 system actor），但请求里中段 system
                    // 是所有 wire 都要处理的异形——BUG-2026-11-15-03（提升
                    // 顶层后 messages 为空被 400）与 2026-11-17 复盘（注意力
                    // 位移、被读成空发）的教训都收敛到这条原位 user 轮，
                    // gate 不再需要按文本嗅探。
                    // widget 快照按正文 <widget-state> 标记还原提醒通道
                    // name：落库/重建与发出时同字节、同标记，stale 边界据此跳过。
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
                        // 工具调用锚点块不携带文本;tool_use 由 ToolCall 块补。
                        _ => message.content.push(ContentBlock::Text { text: text.clone() }),
                    }
                }
                if let Some(call_id) = &block.tool_call_id {
                    // 纯工具调用轮没有正文块（无答案/思考）：必须按需建
                    // assistant 组，否则次回合重建会静默丢弃 ToolUse，破坏
                    // 历史与前缀缓存。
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
                // E06:重放不可变的调用终态;不查进程当前状态推断调用成功,
                // 也不因后来 exit 1 翻成历史 error。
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
                // 工具图以兄弟 ImageRef 块重建(哈希直投,不读盘)。
                messages.push(tool_result_message(call_id.as_str(), &text, ok, &block.images));
            }
            // 系统块（压缩摘要/横幅）是重建边界,不进模型上下文。
            BlockKind::System => {
                flush_assistant(&mut messages, group.take());
            }
        }
    }
    flush_assistant(&mut messages, group.take());
    messages
}

/// Stop 门信封的 last_assistant_message:assistant Text 块按序拼接。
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

/// 腾出交接机会：只折工具结果的**模型投影正文**，`tool_use`/`tool_result` 配对、
/// 状态与展示侧 summary 一律不动（折叠走 `set_model_projection` 这条现成口，与
/// 工具侧折叠同一语义）。返回真正被折掉的条数。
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

/// 工具结果消息构造单点（wire 投影边界）：文本来自
/// `ToolExecResult.content`（`project_model` / `project_model_failure()` 口径），
/// 信封构造收敛到 `qaqh_workspace::execution::wire_tool_result`。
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
    // 工具图以兄弟 ImageRef 块回传（字节已外置落盘，gate 请求构建期按需读盘）；
    // messages/chat/responses/gemini 四端点投影共用这一表示。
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
