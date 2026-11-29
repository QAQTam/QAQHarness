//! provider 阶段执行(v4.10 P5-2 自驱动器拆出的轮次执行器)。
//!
//! 职责:轮头合并(steer/widget)→ 重发形态分派(A/B/D 路 + 退避)→
//! `ProviderPort::run_round` → 占用记账(note_context)→ 结果映射回灌。
//! 事件序与 v4.9 `run_turn` 的 rounds 循环逐分支对齐。

use std::sync::Arc;
use std::time::Duration;

use qaqh_core_vocab::{BlockId, ContentRef, ProviderFinish as VocabProviderFinish, TurnId};
use qaqh_ringing_v3::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};
use qaqh_types::Message;
use tokio::sync::watch;

use crate::loop_driver::Next;
use crate::loop_sm::{DeclaredToolUse, LoopInput};
use crate::ports::{ProviderPort, ProviderRequest, SessionSink};
use crate::progress::ProgressStream;
use crate::provider_port::{OwnerSink, clone_outcome};
use crate::progress::AttemptBlocks;
use crate::provider_job::{self, Evidence, ProviderFinish, ProviderOutcome};
use crate::session_input::{WIDGET_STATE_NAME, assistant_text, unix_now_ms};
use crate::session_loop::{MAX_TURN_RETRIES, SessionLoop};
use crate::session_persist::{
    RESPONSE_PERSIST_FAILED, persist_failure_message, usage_to_vocab,
};

/// 重发计划(驱动器私有):退避秒数与 A/B/D 路形态。
pub(crate) struct RetryPlan {
    /// 退避窗口(0 = 终态 incomplete 重发,不退避)。
    pub backoff_secs: u64,
    /// 重发公告的错误文案。
    pub error_text: String,
    /// A 路 prefill 前缀(B/D 路为 None)。
    pub seed: Option<String>,
}

/// `CallProvider` 执行:轮头合并(steer/widget)→ 重发形态分派 → run_round →
/// 结果映射(取消/重发/终态) → 完成回灌。
pub(crate) async fn provider_phase(loop_: &Arc<SessionLoop>, turn_id: &TurnId, round: u32) -> Next {
    let sink: &dyn SessionSink = loop_.as_ref();
    let port: &dyn ProviderPort = loop_.as_ref();
    let cancel_rx = {
        let runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_ref() {
            Some(runtime) => runtime.cancel.subscribe(),
            None => return Next::None,
        }
    };

    // ── 轮头:Steer/Interject 合并 + widget 快照回流(v4.9 顺序)──
    let (steers, widget_contexts, retry_plan) = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_mut() {
            Some(runtime) => (
                std::mem::take(&mut runtime.steers),
                std::mem::take(&mut runtime.widget_contexts),
                runtime.retry.take(),
            ),
            None => return Next::None,
        }
    };
    for text in steers {
        push_user_message(loop_, turn_id, text, None).await;
    }
    if !widget_contexts.is_empty() {
        // widget-directive §4:结构化状态回流。快照作为 durable Input 落库,
        // 与发出的消息共用同一份字节:下一回合重建逐字节重现,零字节反转。
        let payload =
            serde_json::to_string(&widget_contexts).unwrap_or_else(|_| "[]".to_string());
        let text = format!("<widget-state>\n{payload}\n</widget-state>");
        // 落库成功才并入 messages:保证发出的每个字节都能从历史重建。
        // 失败只记日志并丢弃这次快照(best-effort,不制造字节反转)。
        let block = BlockView {
            block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
                .expect("block id is kernel-generated ulid text"),
            turn_id: Some(turn_id.clone()),
            ord: 0,
            kind: BlockKind::User,
            content: ContentRef::Inline { text: text.clone() },
            tool_call_id: None,
            created_at_ms: unix_now_ms().max(0) as u64,
            actor: Some(BlockActor::System),
            purpose: Some(V3InputPurpose::Interject),
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        };
        match sink.append_block(block).await {
            Ok(()) => {
                push_widget_message(loop_, turn_id, text).await;
            }
            Err(error) => log::warn!(
                "[loop] {} widget state persist failed: {error}",
                loop_.session_id
            ),
        }
    }

    // ── 重发形态分派(预算已由状态机扣除;退避与注入在此落地)──
    if let Some(plan) = retry_plan {
        let attempt = {
            let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match runtime.as_mut() {
                Some(runtime) => {
                    runtime.attempt_no += 1;
                    runtime.attempt_no
                }
                None => return Next::None,
            }
        };
        if plan.backoff_secs > 0 {
            sink.retry_notice(
                attempt,
                1 + MAX_TURN_RETRIES,
                plan.backoff_secs,
                &plan.error_text,
            );
            // 退避窗口 cancel-aware:取消即按取消结算,不再重发。
            let mut backoff_rx = cancel_rx.clone();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(plan.backoff_secs)) => {}
                _ = wait_for_turn_cancel(&mut backoff_rx) => {
                    return Next::Input(LoopInput::ProviderFailed {
                        round,
                        retryable: false,
                        message: "cancelled by turn cancel".to_string(),
                    });
                }
            }
        } else {
            sink.retry_notice(attempt, 1 + MAX_TURN_RETRIES, 0, &plan.error_text);
        }
        if let Some(seed) = plan.seed {
            let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(runtime) = runtime.as_mut() {
                runtime.text_seed = Some(seed);
            }
        }
    }

    // ── 请求构造 ── durable messages 保持纯追加:本轮发出的每个历史字节,
    // 下一回合重建时逐字节重现。widget 快照已落库并在 messages 中(消息即
    // 历史、零反转);唯一瞬态是 prefill 续写锚点,它必须是请求最后一条消息。
    let (messages, seed, blocks, attempt_no) = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(runtime) = runtime.as_mut() else { return Next::None };
        runtime.attempt_no += 1;
        let attempt_no = runtime.attempt_no;
        let spec = loop_.current_spec();
        let blocks = AttemptBlocks::new(turn_id.as_str(), &spec.provider.model);
        runtime.blocks = Some(blocks.clone());
        let mut request = runtime.messages.clone();
        let seed = runtime.text_seed.take();
        if let Some(prefix) = seed.clone() {
            request.push(Message {
                msg_id: None,
                role: "assistant".into(),
                // 续写锚点不是应答:name 标记后 stale 边界扫描会跳过它。
                name: Some("qaqh_prefill".into()),
                content: vec![qaqh_types::ContentBlock::Text { text: prefix }],
            });
        }
        (request, seed, blocks, attempt_no)
    };
    let progress = ProgressStream {
        sink: Arc::new(OwnerSink::new(Arc::clone(&loop_.owner))),
        blocks: blocks.clone(),
    };
    let outcome = port
        .run_round(ProviderRequest {
            turn_id: turn_id.clone(),
            round,
            messages,
            text_seed: seed,
            cancel: cancel_rx.clone(),
            progress: Some(progress),
        })
        .await;
    note_context(loop_, &outcome);

    // ── 结果映射 ──
    let budget = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map_or(0, |active| active.retry_budget)
    };
    let folded = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().is_some_and(|active| active.folded_this_turn)
    };
    let retryable_raw = provider_job::retryable_failure(&outcome);
    let usage_vocab = outcome.usage.as_ref().map(usage_to_vocab);

    match outcome.evidence {
        // 未出发:确认取消或 provider 准备失败,无任何可见输出。
        Evidence::NotStarted => {
            merge_side_usage(loop_, &outcome);
            let message = if outcome.cancelled {
                "cancelled before provider request started".to_string()
            } else {
                outcome
                    .error
                    .clone()
                    .unwrap_or_else(|| "provider request did not start".to_string())
            };
            Next::Input(LoopInput::ProviderFailed {
                round,
                retryable: false,
                message,
            })
        }
        // 已出发但无终态:瞬态类失败(见 retryable_failure)按 turn 预算原样
        // 重发——重发窗口内 timeline 零写入,同 messages 重入轮头即可;否则
        // 保留已流出文本,按取消或 provider 失败结算。
        Evidence::StartedUnknown => {
            if budget > 0 && !folded && retryable_raw {
                merge_side_usage(loop_, &outcome);
                let delay_secs = turn_retry_backoff_secs(attempt_no);
                let error_text = outcome
                    .error
                    .clone()
                    .unwrap_or_else(|| "provider request failed".to_string());
                let plan = if outcome.partial_text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    // A 路:纯文本截断 → prefill 前缀 + seed 续写。前缀只进
                    // 本次请求 clone 的瞬态尾,永不混进 durable messages。
                    RetryPlan {
                        backoff_secs: delay_secs,
                        error_text: error_text.clone(),
                        seed: outcome.partial_text.clone(),
                    }
                } else {
                    // D 路:无可续素材 → 整 turn 原样重发。
                    RetryPlan {
                        backoff_secs: delay_secs,
                        error_text: error_text.clone(),
                        seed: None,
                    }
                };
                {
                    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(runtime) = runtime.as_mut() {
                        runtime.retry = Some(plan);
                        runtime.last_outcome = Some(clone_outcome(&outcome));
                    }
                }
                if !outcome.partial_tools.is_empty() {
                    // B 路:截断的工具调用 → 注入失败 ToolResult。与终态
                    // incomplete 分支共用 inject_failed_tool_results,避免
                    // 两条边界各写一份、其中一条漏掉重试。
                    if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                        return Next::FailTurn(
                            RESPONSE_PERSIST_FAILED.to_string(),
                            persist_failure_message(&error),
                        );
                    }
                }
                Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: true,
                    message: error_text,
                })
            } else {
                // 任务1:seal 写库失败不得当正常中断收尾,严禁静默吞错。
                if let Err(error) = sink.seal_partial(turn_id, &blocks, &outcome).await {
                    return Next::FailTurn(
                        RESPONSE_PERSIST_FAILED.to_string(),
                        persist_failure_message(&error),
                    );
                }
                merge_side_usage(loop_, &outcome);
                let message = if outcome.cancelled {
                    "cancelled by turn cancel".to_string()
                } else {
                    outcome
                        .error
                        .clone()
                        .unwrap_or_else(|| "provider request failed".to_string())
                };
                Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: false,
                    message,
                })
            }
        }
        Evidence::Terminal => {
            // 终态响应携带损坏 ToolUse(classify → Incomplete)与流中断同属
            // "工具参数没生成完整"。在 seal 之前拦截:扣一次 turn 预算(状态机),
            // 注入失败 ToolResult,让模型下轮用完整参数重调。
            if budget > 0
                && outcome.finish == Some(ProviderFinish::Incomplete)
                && !outcome.partial_tools.is_empty()
            {
                merge_side_usage(loop_, &outcome);
                let error_text = outcome
                    .incomplete_reason
                    .clone()
                    .unwrap_or_else(|| "incomplete tool call".to_string());
                {
                    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(runtime) = runtime.as_mut() {
                        runtime.retry = Some(RetryPlan {
                            backoff_secs: 0,
                            error_text: error_text.clone(),
                            seed: None,
                        });
                        runtime.last_outcome = Some(clone_outcome(&outcome));
                    }
                }
                if let Err(error) = inject_failed_results(loop_, turn_id, &outcome, &blocks).await {
                    return Next::FailTurn(
                        RESPONSE_PERSIST_FAILED.to_string(),
                        persist_failure_message(&error),
                    );
                }
                return Next::Input(LoopInput::ProviderFailed {
                    round,
                    retryable: true,
                    message: error_text,
                });
            }
            // 任务1 Fail-Closed:seal 失败严禁假报完成,回合立即判死。
            if let Err(error) = sink.seal_response(turn_id, &blocks, &outcome).await {
                return Next::FailTurn(
                    RESPONSE_PERSIST_FAILED.to_string(),
                    persist_failure_message(&error),
                );
            }
            match outcome.finish {
                Some(ProviderFinish::Stop) => {
                    // ADR-0038 Stop 门:block = 拒绝停回合,理由回灌模型续跑;
                    // 一次续跑后不再门控(防环,grok/Claude 同律)。续跑轮的
                    // 用量并入驱动器侧账本,终态结算时合并。
                    if !loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
                        .as_ref()
                        .is_some_and(|runtime| runtime.stop_hook_active)
                    {
                        if let Some(hooks) = loop_.hooks_ref() {
                            let cwd_str = loop_.current_cwd().to_string_lossy().to_string();
                            let last_assistant =
                                outcome.message.as_ref().map(assistant_text);
                            let gate = hooks
                                .stop_gate(last_assistant.as_deref(), false, &cwd_str)
                                .await;
                            if let Some(block) = gate.and_then(|gate| gate.block) {
                                push_user_message(
                                    loop_,
                                    turn_id,
                                    format!("[hooks:stop] {}: {}", block.source, block.reason),
                                    None,
                                )
                                .await;
                                {
                                    let mut runtime = loop_.runtime
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    if let Some(runtime) = runtime.as_mut() {
                                        runtime.stop_hook_active = true;
                                    }
                                }
                                merge_side_usage(loop_, &outcome);
                                // 续跑:同 messages 重入轮头(状态机已停在
                                // RequestingProvider,直接重跑 provider 阶段)。
                                return Box::pin(provider_phase(loop_, turn_id, round)).await;
                            }
                        }
                    }
                    Next::Input(LoopInput::ProviderCompleted {
                        round,
                        finish: VocabProviderFinish::Stop,
                        usage: usage_vocab,
                        tool_uses: Vec::new(),
                    })
                }
                Some(ProviderFinish::ToolUse) => {
                    let tool_uses = declared_uses(&outcome);
                    if tool_uses.is_empty() {
                        Next::Input(LoopInput::ProviderCompleted {
                            round,
                            finish: VocabProviderFinish::ToolUse,
                            usage: usage_vocab,
                            tool_uses: Vec::new(),
                        })
                    } else {
                        // 补回 Responses 原生回放锚点,使首回合内存态 messages 与
                        // 次回合 SQLite 重建逐字节一致,保住前缀缓存。批次完成后
                        // 由 tool_batch_phase 随 tool_messages 一起并入。
                        let mut assistant =
                            outcome.message.clone().unwrap_or_else(crate::session_persist::empty_assistant);
                        for item in &outcome.opaque_items {
                            assistant.content.push(qaqh_types::ContentBlock::ResponseOutputItem {
                                item: item.clone(),
                            });
                        }
                        {
                            let mut runtime = loop_.runtime
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if let Some(runtime) = runtime.as_mut() {
                                runtime.pending_assistant = Some(assistant);
                            }
                        }
                        Next::Input(LoopInput::ProviderCompleted {
                            round,
                            finish: VocabProviderFinish::ToolUse,
                            usage: usage_vocab,
                            tool_uses,
                        })
                    }
                }
                // Provider 给出了终态,但响应不完整或不可用:已确认失败
                // (码面 provider_incomplete;文案由驱动器在 FinishTurn 执行点
                // 以 incomplete_reason 补齐)。
                Some(ProviderFinish::Length) | Some(ProviderFinish::Incomplete)
                | Some(ProviderFinish::Unknown) => {
                    {
                        let mut runtime = loop_.runtime
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        if let Some(runtime) = runtime.as_mut() {
                            runtime.incomplete_reason = outcome.incomplete_reason.clone();
                        }
                    }
                    let vocab_finish = match outcome.finish {
                        Some(ProviderFinish::Length) => VocabProviderFinish::MaxTokens,
                        _ => VocabProviderFinish::Error,
                    };
                    Next::Input(LoopInput::ProviderCompleted {
                        round,
                        finish: vocab_finish,
                        usage: usage_vocab,
                        tool_uses: Vec::new(),
                    })
                }
                None => {
                    Next::Input(LoopInput::ProviderCompleted {
                        round,
                        finish: VocabProviderFinish::Error,
                        usage: usage_vocab,
                        tool_uses: Vec::new(),
                    })
                }
            }
        }
    }
}


/// 失败轮/Stop 门续跑轮的用量并入驱动器侧账本(终态结算时合并,vocab 口径)。
fn merge_side_usage(loop_: &Arc<SessionLoop>, outcome: &ProviderOutcome) {
    let Some(vocab) = outcome.usage.as_ref().map(usage_to_vocab) else {
        return;
    };
    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(runtime) = runtime.as_mut() {
        crate::loop_sm::reducer::add_usage(&mut runtime.side_usage, Some(vocab));
    }
}


/// steer / watchdog / hook-stop 消息入列(消息即历史,零反转)。
pub(crate) async fn push_user_message(
    loop_: &Arc<SessionLoop>,
    _turn_id: &TurnId,
    text: impl Into<String>,
    name: Option<String>,
) {
    let message = Message {
        msg_id: None,
        role: "user".into(),
        name,
        content: vec![qaqh_types::ContentBlock::Text { text: text.into() }],
    };
    let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(runtime) = runtime.as_mut() {
        runtime.messages.push(message);
    }
}

/// widget 快照消息:提醒通道 name 标记,gate 的 stale_image_boundary 据此
/// 识别"非消化信号"(见 sdk_common)。
async fn push_widget_message(loop_: &Arc<SessionLoop>, _turn_id: &TurnId, text: String) {
    push_user_message(loop_, _turn_id, text, Some(WIDGET_STATE_NAME.to_string())).await;
}


/// provider 终态响应的 ToolUse 投影。
fn declared_uses(outcome: &ProviderOutcome) -> Vec<DeclaredToolUse> {
    outcome
        .message
        .as_ref()
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    qaqh_types::ContentBlock::ToolUse { id, name, input } => {
                        Some(DeclaredToolUse {
                            call_id: qaqh_core_vocab::ToolCallId::new(id.clone())
                                .expect("tool call id is provider-supplied non-empty text"),
                            tool_name: name.clone(),
                            input: input.clone(),
                        })
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}


/// B 路注入(失败 ToolResult 落库 + messages 并入,Fail-Closed)。
/// messages 以 take/put-back 方式脱离运行态锁——运行态锁绝不跨 await。
async fn inject_failed_results(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    outcome: &ProviderOutcome,
    blocks: &AttemptBlocks,
) -> Result<(), qaqh_session::db::DbError> {
    let sink: &dyn SessionSink = loop_.as_ref();
    let mut taken = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime
            .as_mut()
            .map(|runtime| std::mem::take(&mut runtime.messages))
    };
    let Some(ref mut messages) = taken else {
        return Ok(());
    };
    let owned_outcome = clone_outcome(outcome);
    let result = sink
        .inject_failed_tool_results(turn_id, &owned_outcome, blocks, messages)
        .await;
    if let Some(messages) = taken {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(runtime) = runtime.as_mut() {
            runtime.messages = messages;
        }
    }
    result
}




/// 记下占用,并把分母往「实测」方向收敛。
///
/// 声明值只当初始猜测:被接受且用量更大 → 抬;上游判超限 → 压。收敛窗口
/// 同步进状态机回合配置(折叠判定分母),占用读数进 `last_context`。
fn note_context(loop_: &Arc<SessionLoop>, outcome: &ProviderOutcome) {
    let spec = loop_.current_spec();
    let declared = spec.context_window;
    let base_url = spec.provider.base_url.as_str();
    let model = spec.provider.model.as_str();
    if let Some(usage) = outcome.usage.as_ref() {
        let used = crate::handoff::total_input(usage);
        crate::handoff::note_accepted(base_url, model, used, declared);
        let window = crate::handoff::effective_window(base_url, model, declared);
        let occupancy = crate::handoff::occupancy(usage, window);
        {
            let mut sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            sm.observe_effective_window(window);
            sm.observe_occupancy(occupancy.clone());
        }
        *loop_
            .last_occupancy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = occupancy;
    }
    if !outcome.cancelled
        && outcome
            .error
            .as_deref()
            .is_some_and(crate::handoff::is_context_overflow)
    {
        crate::handoff::note_overflow(base_url, model, declared);
    }
}


/// turn 级重发退避:2s 起步,指数增长,8s 封顶(默认预算 1,实际只用到首档)。
fn turn_retry_backoff_secs(attempt: u32) -> u64 {
    2u64.saturating_pow(attempt.saturating_sub(1)).min(8)
}

async fn wait_for_turn_cancel(cancel: &mut watch::Receiver<bool>) {
    while !*cancel.borrow() {
        if cancel.changed().await.is_err() {
            return;
        }
    }
}
