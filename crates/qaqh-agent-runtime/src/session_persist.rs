//! v4.5.1 任务1:回合收口持久化与 Fail-Closed 失败广播模块
//! (修复单 §二.1,宪法 #8 独立子模块——session_loop.rs 只做薄调用接线)。
//!
//! 职责边界:
//! - 负责 `seal_response` / `seal_partial` / `seal_assistant_blocks` 与
//!   `persist_completed` / `persist_cancelled` / `persist_failed` 全部落库收口;
//! - 当 `owner.finish_turn` 落库失败时,经 `owner.emit_turn_persist_failed`
//!   向前端事件流广播 `TurnFinished(Failed)` + `ActivityChanged(Idle)`,防止 UI 挂死;
//! - 本模块**严禁越权调用 `notify_terminal`**,只返回 [`TurnTerminalResolution`]
//!   交由调用方单点触发一次 `notify_terminal` (消除双重触发)。
//!
//! v4.10 P5-1:回合终态由 vocab [`TurnTerminal`] 强类型表达
//! (Completed / Failed{code,message} / Cancelled{code} / Interrupted{code}),
//! 不再有 status 字符串与 `TurnOutcome` 中转;时间线块全部是 V3 [`BlockView`]。

use qaqh_core_vocab::{
    AssistantBlockKind, BlockId, ContentRef, ToolCallId, TurnId, TurnTerminal, UsageInfo,
};
use qaqh_hooks::HookEventName;
use qaqh_ringing_v3::{BlockKind, BlockView};
use qaqh_session::db::DbError;
use qaqh_session::owner::SessionOwner;
use qaqh_types::{ContentBlock, Message};

use crate::progress::AttemptBlocks;
use crate::provider_job::ProviderOutcome;
use crate::session_loop::tool_result_message;

/// 持久化失败统一错误码(修复单 §二.1.2 / §二.1.4)。
pub(crate) const RESPONSE_PERSIST_FAILED: &str = "response_persist_failed";

/// 中断原因(v4.10 P5-1 本地词表,自旧 ringing-contract fact 下放;
/// `Interrupted` 终态的 `code` 由此映射)。当前调用面只产生 `Crash`;
/// 其余变体保留为完整词表,供后续中断路径接入。
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum InterruptReason {
    Crash,
    Restart,
    CancelBeforeSeal,
    UnknownFact,
}

impl InterruptReason {
    /// 稳定 snake_case 机器码(`Interrupted{code}` 的载荷)。
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Crash => "crash",
            Self::Restart => "restart",
            Self::CancelBeforeSeal => "cancel_before_seal",
            Self::UnknownFact => "unknown_fact",
        }
    }
}

/// 回合级用量(`qaqh_types` 网关口径) → vocab 用量(V3 wire 口径)。
/// 缓存命中只在上游真实上报过缓存字段时携带;推理 token 未报告/为零都不造数。
pub(crate) fn usage_to_vocab(usage: &qaqh_types::UsageInfo) -> UsageInfo {
    UsageInfo {
        input_tokens: u64::from(usage.prompt_tokens),
        output_tokens: u64::from(usage.completion_tokens),
        cached_input_tokens: (usage.cache_usage_reported == Some(true))
            .then(|| u64::from(usage.prompt_cache_hit_tokens)),
        reasoning_tokens: (usage.reasoning_tokens > 0)
            .then(|| u64::from(usage.reasoning_tokens)),
    }
}

/// 持久化收口结果:交由 `SessionLoop` 单点观测 stop hook 与触发一次 `notify_terminal`。
pub(crate) struct TurnTerminalResolution {
    pub terminal: TurnTerminal,
    pub error: Option<String>,
    pub stop_hook: Option<(HookEventName, String)>,
}

/// 盘满时给出用户可读的明确提示(修复单 §二.1.4);其余持久化错误原样透传。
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
        role: "assistant".into(),
        name: None,
        content: Vec::new(),
    }
}

/// 终态 seal:推理块 + 答案块,复用流式展示的 block 身份。任一 `append_block`
/// 失败立即向上传播(任务1 Fail-Closed),严禁 `.ok()` 吞错后假报完成。
pub(crate) async fn seal_response(
    owner: &SessionOwner,
    turn: &TurnId,
    blocks: &AttemptBlocks,
    outcome: &ProviderOutcome,
) -> Result<(), DbError> {
    let message = outcome.message.clone().unwrap_or_else(empty_assistant);
    let mut reasoning = String::new();
    let mut answer = String::new();
    for block in &message.content {
        match block {
            ContentBlock::Reasoning {
                reasoning: text, ..
            } => reasoning.push_str(text),
            ContentBlock::Text { text } => answer.push_str(text),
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

/// 中断路径的 seal:只保留已流出文本,无用量。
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

/// 两条 seal 的共同落库体(任务1 消重)。纯工具调用轮 answer 恒空:空文本且
/// 无模型标注时不 seal,否则每个工具轮都落库并广播一个空 assistant 块
/// (UI 冒空气泡,快照 bootstrap 也原样携带)。
async fn seal_assistant_blocks(
    owner: &SessionOwner,
    turn: &TurnId,
    blocks: &AttemptBlocks,
    outcome: &ProviderOutcome,
    reasoning: String,
    answer: String,
    usage: Option<UsageInfo>,
) -> Result<(), DbError> {
    if !reasoning.is_empty() {
        owner
            .append_block(assistant_block(
                blocks.reasoning_block_id.clone(),
                turn.clone(),
                AssistantBlockKind::Reasoning,
                reasoning,
                blocks.model.clone(),
                None,
                None,
            ))
            .await?;
    }
    if !answer.is_empty() {
        owner
            .append_block(assistant_block(
                blocks.answer_block_id.clone(),
                turn.clone(),
                AssistantBlockKind::Text,
                answer,
                blocks.model.clone(),
                usage,
                outcome.generated_ms,
            ))
            .await?;
    }
    Ok(())
}

/// 助手块构造单点:V3 `BlockView` 的必填字段一次给齐,`ord=0` 由 owner 落库回填。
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

/// 统一回合终态落库与 Fail-Closed 内存广播:
/// 落库失败时响亮记日志、强制向前端事件流广播 `TurnFinished(Failed)` + `Idle`,
/// 并合并原失败原因与持久化失败提示供上层单次上报 `terminal_port`。
async fn persist_turn_or_emit_failure(
    owner: &SessionOwner,
    turn: &TurnId,
    terminal: TurnTerminal,
    usage: Option<qaqh_types::UsageInfo>,
    original_failure: Option<(&str, &str)>,
) -> Result<(), String> {
    let usage_vocab = usage.as_ref().map(usage_to_vocab);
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
    usage: Option<qaqh_types::UsageInfo>,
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
    usage: Option<qaqh_types::UsageInfo>,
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
    usage: Option<qaqh_types::UsageInfo>,
    code: &str,
    message: &str,
) -> TurnTerminalResolution {
    let detail = match persist_turn_or_emit_failure(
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
        Ok(()) => format!("{code}: {message}"),
        Err(merged_msg) => format!("{RESPONSE_PERSIST_FAILED}: {merged_msg}"),
    };
    TurnTerminalResolution {
        terminal: TurnTerminal::Failed {
            code: RESPONSE_PERSIST_FAILED.to_string(),
            message: detail.clone(),
        },
        error: Some(detail.clone()),
        stop_hook: Some((HookEventName::StopFailure, detail)),
    }
}

/// 中断路径 Fail-Closed 收口（v4.6 P3-0）：
/// 若此前清理挂起交互已失败则直接按 `response_persist_failed` 判死；否则写入
/// `Interrupted` 终态，写库失败时广播 `TurnFinished(Failed)` + `Idle` 并单点返回
/// 供调用方触发一次 `notify_terminal`。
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

/// 声明工具调用并落库 `ToolCall` 时间线块（v4.6 P3-0 Fail-Closed）：
/// 任一步写库失败立即报错中止派发/重试注入，严禁在未落库状态下继续修改 `messages`。
pub(crate) async fn declare_tool_call(
    owner: &SessionOwner,
    turn: &TurnId,
    call_id: &str,
    tool_name: &str,
    input: &serde_json::Value,
) -> Result<(), DbError> {
    owner
        .declare_tool_call(call_id, turn.as_str(), tool_name, Some(input.clone()))
        .await
        .inspect_err(|error| log::error!("[loop] declare {call_id} failed: {error}"))?;
    owner
        .append_block(BlockView {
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
        })
        .await
        .inspect_err(|error| {
            log::error!("[loop] append ToolCall block {call_id} failed: {error}");
        })
}

/// B 路重发的公共落盘/组消息逻辑（v4.6 P3-0 Fail-Closed）：
/// 截断的文本前缀、`declare_tool_call` 与失败 `ToolResult` 块全部落库成功后才
/// 并入 `messages`，任一写库失败立即返回 `Err(DbError)`，交由主循环统一收口为
/// `finish_persist_failed`。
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
        // 前缀是被截断消息的已产出部分，下一 attempt 的新消息不含它。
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
        reply.push(ContentBlock::Text { text: prefix });
    }
    let mut tool_messages = Vec::new();
    for tool in &outcome.partial_tools {
        let input = serde_json::from_str::<serde_json::Value>(&tool.args_text)
            .unwrap_or(serde_json::Value::Object(Default::default()));
        reply.push(ContentBlock::ToolUse {
            id: tool.call_id.clone(),
            name: tool.name.clone(),
            input: input.clone(),
        });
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
    // 落库全部成功后才并入 messages，与正常 ToolUse 分支同形。
    messages.push(Message {
        msg_id: None,
        role: "assistant".into(),
        name: None,
        content: reply,
    });
    messages.extend(tool_messages);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OS 层盘满(StorageFull)必须翻译成明确的中文提示,供
    /// TurnTerminal::Failed 携带(修复单 §二.1.4)。SQLITE_FULL → DiskFull 的
    /// 翻译由 session_loop_tests 的盘满端到端反证真实覆盖。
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

    /// 非盘满错误原样透传,不冒充磁盘满。
    #[test]
    fn other_errors_pass_through_verbatim() {
        let error = DbError::Corrupt("bad row".to_string());
        assert!(!error.is_disk_full());
        assert_eq!(
            persist_failure_message(&error),
            "corrupt business row: bad row"
        );
    }

    /// 网关用量 → vocab 用量:缓存命中只在上游真实上报过缓存字段时携带。
    #[test]
    fn usage_mapping_keeps_reported_cache_only() {
        let mut usage = qaqh_types::UsageInfo::default();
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
