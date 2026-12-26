#![cfg_attr(not(test), forbid(unsafe_code))]

use qaqh_protocol::{
    AssistantBlockKind, BlockId, ContentRef, ToolCallId, TurnId, TurnTerminal, UsageInfo,
};
use qaqh_config_schema::hooks::HookEventName;
use qaqh_protocol::{BlockKind, BlockView};
use qaqh_session::db::DbError;
use qaqh_session::owner::SessionOwner;
use qaqh_llm::{ContentPart, Message};

use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::context_manager::tool_result_message;
use qaqh_llm::Role;

pub(crate) const RESPONSE_PERSIST_FAILED: &str = "response_persist_failed";

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub enum InterruptReason {
    Crash,
    Restart,
    CancelBeforeSeal,
    UnknownFact,
}

impl InterruptReason {

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Crash => "crash",
            Self::Restart => "restart",
            Self::CancelBeforeSeal => "cancel_before_seal",
            Self::UnknownFact => "unknown_fact",
        }
    }
}

pub(crate) fn usage_to_vocab(usage: &qaqh_config_schema::provider::ProviderUsage) -> UsageInfo {
    UsageInfo {
        input_tokens: u64::from(usage.prompt_tokens),
        output_tokens: u64::from(usage.completion_tokens),
        cached_input_tokens: (usage.cache_usage_reported == Some(true))
            .then(|| u64::from(usage.prompt_cache_hit_tokens)),
        reasoning_tokens: (usage.reasoning_tokens > 0)
            .then(|| u64::from(usage.reasoning_tokens)),
    }
}

pub(crate) struct TurnTerminalResolution {
    pub terminal: TurnTerminal,
    pub error: Option<String>,
    pub stop_hook: Option<(HookEventName, String)>,
}

pub(crate) fn persist_failure_message(error: &DbError) -> String {
    if error.is_disk_full() {
        format!("磁盘空间不足，上下文未保存: {error}")
    } else {
        error.to_string()
    }
}

pub(crate) fn empty_assistant() -> Message {
    Message {
        msg_id: None,
        role: Role::Assistant,
        name: None,
        parts: Vec::new(),
    }
    }

pub(crate) async fn seal_response(
    owner: &SessionOwner,
    turn: &TurnId,
    blocks: &AttemptBlocks,
    outcome: &ProviderOutcome,
) -> Result<(), DbError> {
    let message = outcome.message.clone().unwrap_or_else(empty_assistant);
    let mut reasoning = String::new();
    let mut answer = String::new();
    for block in &message.parts {
        match block {
            ContentPart::Reasoning(part) => {
                reasoning.push_str(part.display_text().unwrap_or(""))
            }
            ContentPart::Text { text, .. } => answer.push_str(text),
            _ => {}
        }
    }
    let reasoning = if reasoning.is_empty() {
        outcome.partial_reasoning.clone().unwrap_or_default()
    } else {
        reasoning
    };
    let answer = if answer.is_empty() {
        outcome.partial_text.clone().unwrap_or_default()
    } else {
        answer
    };
    seal_assistant_blocks(
        owner,
        turn,
        blocks,
        outcome,
        reasoning,
        answer,
        outcome.usage.as_ref().map(usage_to_vocab),
    )
    .await
}

pub(crate) async fn seal_partial(
    owner: &SessionOwner,
    turn: &TurnId,
    blocks: &AttemptBlocks,
    outcome: &ProviderOutcome,
) -> Result<(), DbError> {
    seal_assistant_blocks(
        owner,
        turn,
        blocks,
        outcome,
        outcome.partial_reasoning.clone().unwrap_or_default(),
        outcome.partial_text.clone().unwrap_or_default(),
        None,
    )
    .await
}

async fn seal_assistant_blocks(
    owner: &SessionOwner,
    turn: &TurnId,
    blocks: &AttemptBlocks,
    outcome: &ProviderOutcome,
    reasoning: String,
    answer: String,
    usage: Option<UsageInfo>,
) -> Result<(), DbError> {
    let answer_opaque: &[serde_json::Value] = if !answer.is_empty() {
        &outcome.opaque_items
    } else {
        &[]
    };
    let reasoning_opaque: &[serde_json::Value] = if answer.is_empty() && !reasoning.is_empty() {
        &outcome.opaque_items
    } else {
        &[]
    };
    let reasoning_usage = if answer.is_empty() {
        usage.clone()
    } else {
        None
    };
    if !reasoning.is_empty() {
        owner
            .append_block_with_opaque(
                assistant_block(
                    blocks.reasoning_block_id.clone(),
                    turn.clone(),
                    AssistantBlockKind::Reasoning,
                    reasoning,
                    blocks.model.clone(),
                    reasoning_usage,
                    None,
                ),
                reasoning_opaque,
            )
            .await?;
    }
    if !answer.is_empty() {
        owner
            .append_block_with_opaque(
                assistant_block(
                    blocks.answer_block_id.clone(),
                    turn.clone(),
                    AssistantBlockKind::Text,
                    answer,
                    blocks.model.clone(),
                    usage,
                    outcome.generated_ms,
                ),
                answer_opaque,
            )
            .await?;
    }
    Ok(())
}

fn assistant_block(
    block_id: String,
    turn_id: TurnId,
    kind: AssistantBlockKind,
    text: String,
    model: String,
    usage: Option<UsageInfo>,
    generated_ms: Option<u64>,
) -> BlockView {
    let kind = match kind {
        AssistantBlockKind::Reasoning => BlockKind::Reasoning,
        AssistantBlockKind::Text => BlockKind::Answer,
    };
    BlockView {
        block_id: BlockId::new(block_id).expect("block id is kernel-generated ulid text"),
        turn_id: Some(turn_id),
        ord: 0,
        kind,
        content: ContentRef::Inline { text },
        tool_call_id: None,
        created_at_ms: now_ms_u64(),
        actor: None,
        purpose: None,
        model: Some(model),
        usage,
        generated_ms,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    }
}

fn now_ms_u64() -> u64 {
    qaqh_session::db::util::now_ms().max(0) as u64
}

async fn persist_turn_or_emit_failure(
    owner: &SessionOwner,
    turn: &TurnId,
    terminal: TurnTerminal,
    usage: Option<UsageInfo>,
    original_failure: Option<(&str, &str)>,
) -> Result<(), String> {
    let usage_vocab = usage;
    if let Err(error) = owner
        .finish_turn(turn.as_str(), terminal, usage_vocab.clone())
        .await
    {
        log::error!("[session] finish_turn persist failed: {error}");
        let persist_msg = persist_failure_message(&error);
        let merged_msg = match original_failure {
            Some((orig_code, orig_msg)) if orig_code == RESPONSE_PERSIST_FAILED => {
                format!("{orig_msg}; 终态落库失败: {persist_msg}")
            }
            Some((orig_code, orig_msg)) => format!("{orig_code}: {orig_msg}; {persist_msg}"),
            None => persist_msg,
        };
        owner
            .emit_turn_persist_failed(
                turn.as_str(),
                usage_vocab,
                RESPONSE_PERSIST_FAILED,
                merged_msg.clone(),
            )
            .await;
        return Err(merged_msg);
    }
    Ok(())
}

pub(crate) async fn persist_completed(
    owner: &SessionOwner,
    turn: &TurnId,
    usage: Option<UsageInfo>,
) -> TurnTerminalResolution {
    match persist_turn_or_emit_failure(
        owner,
        turn,
        TurnTerminal::Completed,
        usage,
        None,
    )
    .await
    {
        Ok(()) => TurnTerminalResolution {
            terminal: TurnTerminal::Completed,
            error: None,
            stop_hook: None,
        },
        Err(merged_msg) => {
            let detail = format!("{RESPONSE_PERSIST_FAILED}: {merged_msg}");
            TurnTerminalResolution {
                terminal: TurnTerminal::Failed {
                    code: RESPONSE_PERSIST_FAILED.to_string(),
                    message: detail.clone(),
                },
                error: Some(detail.clone()),
                stop_hook: Some((HookEventName::StopFailure, detail)),
            }
        }
    }
}

pub(crate) async fn persist_cancelled(
    owner: &SessionOwner,
    turn: &TurnId,
    usage: Option<UsageInfo>,
) -> TurnTerminalResolution {
    match persist_turn_or_emit_failure(
        owner,
        turn,
        TurnTerminal::Cancelled {
            code: "turn_cancelled".to_string(),
        },
        usage,
        None,
    )
    .await
    {
        Ok(()) => TurnTerminalResolution {
            terminal: TurnTerminal::Cancelled {
                code: "turn_cancelled".to_string(),
            },
            error: None,
            stop_hook: Some((HookEventName::StopCancelled, "cancelled".to_string())),
        },
        Err(merged_msg) => {
            let detail = format!("{RESPONSE_PERSIST_FAILED}: {merged_msg}");
            TurnTerminalResolution {
                terminal: TurnTerminal::Failed {
                    code: RESPONSE_PERSIST_FAILED.to_string(),
                    message: detail.clone(),
                },
                error: Some(detail.clone()),
                stop_hook: Some((HookEventName::StopFailure, detail)),
            }
        }
    }
}

pub(crate) async fn persist_failed(
    owner: &SessionOwner,
    turn: &TurnId,
    usage: Option<UsageInfo>,
    code: &str,
    message: &str,
) -> TurnTerminalResolution {
    let (resolved_code, detail) = match persist_turn_or_emit_failure(
        owner,
        turn,
        TurnTerminal::Failed {
            code: code.to_string(),
            message: message.to_string(),
        },
        usage,
        Some((code, message)),
    )
    .await
    {
        Ok(()) => (code.to_string(), format!("{code}: {message}")),
        Err(merged_msg) => (
            RESPONSE_PERSIST_FAILED.to_string(),
            format!("{RESPONSE_PERSIST_FAILED}: {merged_msg}"),
        ),
    };
    log::error!(
        "turn {} failed ({}): {}",
        turn.as_str(),
        resolved_code,
        detail
    );
    TurnTerminalResolution {
        terminal: TurnTerminal::Failed {
            code: resolved_code,
            message: detail.clone(),
        },
        error: Some(detail.clone()),
        stop_hook: Some((HookEventName::StopFailure, detail)),
    }
}

pub(crate) async fn persist_interrupted(
    owner: &SessionOwner,
    turn: &TurnId,
    reason: InterruptReason,
    interaction_error: Option<DbError>,
) -> TurnTerminalResolution {
    let detail = reason.code();
    if let Some(error) = interaction_error {
        let merged = format!("interrupted: {detail}; {}", persist_failure_message(&error));
        return persist_failed(owner, turn, None, RESPONSE_PERSIST_FAILED, &merged).await;
    }
    match persist_turn_or_emit_failure(
        owner,
        turn,
        TurnTerminal::Interrupted {
            code: detail.to_string(),
        },
        None,
        Some(("interrupted", detail)),
    )
    .await
    {
        Ok(()) => TurnTerminalResolution {
            terminal: TurnTerminal::Interrupted {
                code: detail.to_string(),
            },
            error: Some(format!("interrupted: {detail}")),
            stop_hook: Some((HookEventName::StopCancelled, detail.to_string())),
        },
        Err(merged_msg) => {
            let detail = format!("{RESPONSE_PERSIST_FAILED}: {merged_msg}");
            TurnTerminalResolution {
                terminal: TurnTerminal::Failed {
                    code: RESPONSE_PERSIST_FAILED.to_string(),
                    message: detail.clone(),
                },
                error: Some(detail.clone()),
                stop_hook: Some((HookEventName::StopFailure, detail)),
            }
        }
    }
}

pub(crate) async fn declare_tool_call(
    owner: &SessionOwner,
    turn: &TurnId,
    call_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
) -> Result<(), DbError> {
    declare_tool_call_with_opaque(owner, turn, call_id, tool_name, input, &[]).await
}

pub(crate) async fn declare_tool_call_with_opaque(
    owner: &SessionOwner,
    turn: &TurnId,
    call_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
    opaque_items: &[serde_json::Value],
) -> Result<(), DbError> {
    owner
        .declare_tool_call(call_id, turn.as_str(), tool_name, Some(input.clone()))
        .await
        .inspect_err(|error| log::error!("[loop] declare {call_id} failed: {error}"))?;
    owner
        .append_block_with_opaque(
            BlockView {
                block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
                    .expect("block id is kernel-generated ulid text"),
                turn_id: Some(turn.clone()),
                ord: 0,
                kind: BlockKind::ToolCall,
                content: ContentRef::Inline {
                    text: String::new(),
                },
                tool_call_id: Some(
                    ToolCallId::new(call_id.to_string())
                        .expect("tool call id is caller-supplied non-empty text"),
                ),
                created_at_ms: now_ms_u64(),
                actor: None,
                purpose: None,
                model: None,
                usage: None,
                generated_ms: None,
                images: Vec::new(),
                attachments: Vec::new(),
                inter_agent: None,
                subagent_terminal: None,
            },
            opaque_items,
        )
        .await
        .inspect_err(|error| {
            log::error!("[loop] append ToolCall block {call_id} failed: {error}");
        })
}

pub(crate) async fn inject_failed_tool_results(
    owner: &SessionOwner,
    turn: &TurnId,
    outcome: &ProviderOutcome,
    blocks: &AttemptBlocks,
    messages: &mut Vec<Message>,
) -> Result<(), DbError> {
    let prefix = outcome
        .partial_text
        .clone()
        .filter(|t| !t.trim().is_empty());
    if let Some(prefix) = &prefix {

        owner
            .append_block(assistant_block(
                format!("block_{}", ulid::Ulid::generate()),
                turn.clone(),
                AssistantBlockKind::Text,
                prefix.clone(),
                blocks.model.clone(),
                None,
                outcome.generated_ms,
            ))
            .await
            .inspect_err(|error| {
                log::error!("[loop] inject partial prefix append_block failed: {error}");
            })?;
    }
    let mut reply = Vec::new();
    if let Some(prefix) = prefix {
        reply.push(ContentPart::Text { text: prefix, provider_state: None });
    }
    let mut tool_messages = Vec::new();
    for tool in &outcome.partial_tools {
        let input = serde_json::from_str::<serde_json::Value>(&tool.args_text)
            .unwrap_or(serde_json::Value::Object(Default::default()));
        reply.push(ContentPart::tool_use(tool.call_id.clone(), tool.name.clone(), input.clone()));
        declare_tool_call(owner, turn, &tool.call_id, &tool.name, &input).await?;
        let failure = format!(
            "tool call was cut off mid-generation ({} bytes of arguments received); call the tool again with complete arguments",
            tool.args_text.len()
        );
        owner
            .append_block(BlockView {
                block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
                    .expect("block id is kernel-generated ulid text"),
                turn_id: Some(turn.clone()),
                ord: 0,
                kind: BlockKind::ToolResult,
                content: ContentRef::Inline {
                    text: failure.clone(),
                },
                tool_call_id: Some(
                    ToolCallId::new(tool.call_id.clone())
                        .expect("tool call id is caller-supplied non-empty text"),
                ),
                created_at_ms: now_ms_u64(),
                actor: None,
                purpose: None,
                model: None,
                usage: None,
                generated_ms: None,
                images: Vec::new(),
                attachments: Vec::new(),
                inter_agent: None,
                subagent_terminal: None,
            })
            .await
            .inspect_err(|error| {
                log::error!(
                    "[loop] inject failed tool_result {} append_block failed: {error}",
                    tool.call_id
                );
            })?;
        tool_messages.push(tool_result_message(&tool.call_id, &failure, false, &[]));
    }

    messages.push(Message {
        msg_id: None,
        role: Role::Assistant,
        name: None,
    parts: reply,
});
    messages.extend(tool_messages);
    Ok(())
    }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_full_maps_to_explicit_user_facing_hint() {
        let error = DbError::Io(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert!(error.is_disk_full());
        let message = persist_failure_message(&error);
        assert!(
            message.contains("磁盘空间不足，上下文未保存"),
            "盘满提示必须显式: {message}"
        );
    }

    #[test]
    fn other_errors_pass_through_verbatim() {
        let error = DbError::Corrupt("bad row".to_string());
        assert!(!error.is_disk_full());
        assert_eq!(
            persist_failure_message(&error),
            "corrupt business row: bad row"
        );
    }

    #[test]
    fn usage_mapping_keeps_reported_cache_only() {
        let mut usage = qaqh_config_schema::provider::ProviderUsage::default();
        usage.prompt_tokens = 10;
        usage.completion_tokens = 5;
        usage.prompt_cache_hit_tokens = 7;
        let mapped = usage_to_vocab(&usage);
        assert_eq!(mapped.input_tokens, 10);
        assert_eq!(mapped.output_tokens, 5);
        assert_eq!(mapped.cached_input_tokens, None, "未上报缓存字段不得造数");
        usage.cache_usage_reported = Some(true);
        let mapped = usage_to_vocab(&usage);
        assert_eq!(mapped.cached_input_tokens, Some(7));
        usage.reasoning_tokens = 3;
        assert_eq!(usage_to_vocab(&usage).reasoning_tokens, Some(3));
    }
}
