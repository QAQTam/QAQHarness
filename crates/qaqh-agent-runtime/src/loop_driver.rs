//! 薄异步驱动器(spec §1.2):消费 [`LoopEffect`] 清单,经 4 个窄 Trait 触碰
//! 外部世界,把完成事件回灌为 [`LoopInput`]。
//!
//! 纪律:
//! - 所有状态转移只经 `SessionLoop::step_sm`(锁内 `loop_sm::step`,锁外执行);
//! - 运行态锁(`TurnRuntime`)绝不跨 await 持有——控制面(cancel_turn /
//!   send_input)必须随时可进;
//! - Fail-Closed 收口(seal/声明/结果块落库失败)由驱动器单点执行
//!   `finish_turn`,状态机经 `clear_active` 回 Idle 后继续排水队列;
//! - 事件序与 v4.9 一致:取消公告先于排水期结算,终态收口最后。

/// 驱动器持有的回合级运行态:消息流、重发素材、取消信号与触发信封。
/// 状态机只做决策;这里的字段全部是驱动器执行效果所需的瞬态资源。
pub(crate) struct TurnRuntime {
    pub messages: Vec<qaqh_types::Message>,
    pub text_seed: Option<String>,
    /// Stop 门续跑防环位:一次 block 续跑后,本回合的 Stop 不再门控。
    pub stop_hook_active: bool,
    /// 运行中合并(Steer/Interject):下一轮 provider 调用前注入。
    pub steers: Vec<String>,
    /// widget-directive §4:本回合收到的 modelContent 快照(序列化值形态)。
    pub widget_contexts: Vec<serde_json::Value>,
    /// 当前 attempt 号(重发公告口径)。
    pub attempt_no: u32,
    /// 未进入状态机账本的用量(失败轮/Stop 门续跑轮,vocab 口径),终态结算合并。
    pub side_usage: Option<UsageInfo>,
    /// ADR-0014:触发本回合的 inter-agent 信封(终态回传判据)。
    pub trigger: Option<crate::session_input::InterAgentEnvelope>,
    /// 回合取消信号(驱动器与 port 面共用)。
    pub cancel: watch::Sender<bool>,
    /// 上一次 provider 结果(重发形态素材:B 路注入/A 路 seed)。
    pub last_outcome: Option<crate::provider_job::ProviderOutcome>,
    /// 下一次 CallProvider 是重发(重发形态分派 + 退避)。
    pub retry: Option<crate::loop_provider::RetryPlan>,
    /// 当前 attempt 的展示身份(seal 复用)。
    pub blocks: Option<crate::progress::AttemptBlocks>,
    /// provider-incomplete 的具体文案(FinishTurn 消息替换)。
    pub incomplete_reason: Option<String>,
    /// ADR-0038 UserPromptSubmit 放行路径的上下文注入(回合开场一次)。
    pub hook_context: Vec<String>,
    /// 工具批次后的助手消息(含 Responses 原生回放锚点),批次完成后随
    /// tool_messages 一起并入消息流(字节恒等)。
    pub pending_assistant: Option<qaqh_types::Message>,
}

impl TurnRuntime {
    pub(crate) fn new(trigger: Option<crate::session_input::InterAgentEnvelope>) -> (Self, watch::Receiver<bool>) {
        let (cancel, cancel_rx) = watch::channel(false);
        (
            Self {
                messages: Vec::new(),
                text_seed: None,
                stop_hook_active: false,
                steers: Vec::new(),
                widget_contexts: Vec::new(),
                attempt_no: 0,
                side_usage: None,
                trigger,
                cancel,
                last_outcome: None,
                retry: None,
                blocks: None,
                incomplete_reason: None,
                hook_context: Vec::new(),
                pending_assistant: None,
            },
            cancel_rx,
        )
    }
}

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use qaqh_core_vocab::{BlockId, ContentRef, TurnId, TurnTerminal, UsageInfo};
use qaqh_ringing_v3::{BlockActor, BlockKind, BlockView, InputPurpose as V3InputPurpose};
use qaqh_types::Message;
use tokio::sync::{mpsc, watch};

use crate::loop_provider::{provider_phase, push_user_message};
use crate::loop_sm::DeclaredToolUse;
use crate::loop_sm::{LoopEffect, LoopInput};
use crate::ports::{DriverMsg, HookDirectives, SessionSink, ToolBatch, ToolExecutor};
use crate::session_input::{assemble_messages, fold_tool_results, unix_now_ms};
use crate::session_loop::SessionLoop;
use crate::session_persist::{RESPONSE_PERSIST_FAILED, persist_failure_message};
use crate::tool_dispatch::is_control_plane_tool;

/// 驱动器主循环:弱引用挂接,SessionLoop 析构后自然退出。
pub(crate) async fn run_driver(
    loop_weak: Weak<SessionLoop>,
    mut rx: mpsc::UnboundedReceiver<DriverMsg>,
) {
    while let Some(msg) = rx.recv().await {
        let Some(loop_) = loop_weak.upgrade() else {
            break;
        };
        match msg {
            DriverMsg::Effects(effects) => execute_effects(&loop_, effects).await,
        }
    }
}

/// 按序执行效果;完成型效果的回灌输入在执行点步进状态机,新效果继续排队
/// (队列化,避免递归加深)。
async fn execute_effects(loop_: &Arc<SessionLoop>, effects: Vec<LoopEffect>) {
    let mut queue: VecDeque<LoopEffect> = effects.into();
    while let Some(effect) = queue.pop_front() {
        match effect {
            LoopEffect::PersistStartTurn { turn_id, input_id } => {
                match persist_start_turn(loop_, &turn_id, &input_id).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort => {
                        // hook 门拒绝/开回合持久化失败:无终态事实(或中断已单点
                        // 收口),撤销活动槽并照旧排水(v4.9 finish_active 同构)。
                        abort_pending_start(loop_, &turn_id);
                        Box::pin(drain_next(loop_)).await;
                    }
                    Next::None => {}
                }
            }
            LoopEffect::EmitActivity { state, turn_id } => {
                let sink: &dyn SessionSink = loop_.as_ref();
                sink.emit_activity(state, turn_id.as_ref());
            }
            LoopEffect::EmitTurnPhase { turn_id, phase } => {
                let sink: &dyn SessionSink = loop_.as_ref();
                sink.turn_phase(&turn_id, phase);
            }
            LoopEffect::CallProvider { turn_id, round, messages: _ } => {
                match provider_phase(loop_, &turn_id, round).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::ExecuteToolBatch { turn_id, uses } => {
                match tool_batch_phase(loop_, &turn_id, uses).await {
                    Next::Input(input) => feed(loop_, &mut queue, input),
                    Next::FailTurn(code, message) => {
                        Box::pin(fail_turn_driver(loop_, &turn_id, &code, &message)).await;
                    }
                    Next::Abort | Next::None => {}
                }
            }
            LoopEffect::RequestInteraction { .. } => {
                // 预留路径(P5-3/P5-4 暂停-恢复交互面):当前驱动器以
                // InteractionPort 内联等待收口交互,本效果不产生 I/O。
                log::debug!("[loop] {} RequestInteraction reserved for pause/resume surface", loop_.session_id);
            }
            LoopEffect::FoldModelToolOutputs => fold_phase(loop_).await,
            LoopEffect::FinishTurn { turn_id, terminal, usage } => {
                finish_turn_phase(loop_, &turn_id, terminal, usage).await;
            }
            LoopEffect::ScheduleNextQueuedTurn => {
                // 队首输入直接开新回合(不经 send_input:已在队内,续接即
                // 处理)。运行态槽在驱动器侧补建;新效果续入本队列。
                if let Some(mut queued) = loop_.pop_queued_input() {
                    // 排水即回合边界:队首在此成为下一回合。QueueOnly 只相对
                    // 「运行中回合」有意义(边界合流);出队时边界已到,升格为
                    // 触发开回合——弹回队列会让它永远沉睡,还阻塞队内后继
                    // 输入(2026-11-29 排查结论)。
                    if matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::QueueOnly) {
                        queued.purpose = qaqh_ringing_v3::InputPurpose::TriggerTurn;
                    }
                    if loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none() {
                        let trigger = if queued.subagent_terminal.is_none() {
                            queued.inter_agent.clone()
                        } else {
                            None
                        };
                        let (runtime, _) = TurnRuntime::new(trigger);
                        *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
                    }
                    loop_.touch_activity();
                    let effects = loop_.step_sm(LoopInput::SendInput(queued));
                    for effect in effects {
                        queue.push_back(effect);
                    }
                }
            }
        }
    }
}

fn feed(loop_: &Arc<SessionLoop>, queue: &mut VecDeque<LoopEffect>, input: LoopInput) {
    let effects = loop_.step_sm(input);
    for effect in effects {
        queue.push_back(effect);
    }
}

pub(crate) enum Next {
    /// 回灌一个状态机输入。
    Input(LoopInput),
    /// Fail-Closed 终态(码,文案):驱动器单点收口。
    FailTurn(String, String),
    /// 撤销活动槽(无终态事实)。
    Abort,
    None,
}

/// `PersistStartTurn` 执行:hook 门 → start_turn → 输入块落库 → 上下文组装。
async fn persist_start_turn(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    input_id: &qaqh_core_vocab::InputId,
) -> Next {
    let sink: &dyn SessionSink = loop_.as_ref();
    // 运行态槽(facade 空闲路径已建;驱动器排水路径兜底)。
    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if runtime.is_none() {
            let (slot, _) = TurnRuntime::new(None);
            *runtime = Some(slot);
        }
    }
    let pending = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map(|active| active.pending_input.clone())
    };
    let Some(queued) = pending else {
        return Next::None;
    };
    // ADR-0038 UserPromptSubmit 门:block 的 prompt 不入库、不建回合
    // (start_turn 未调用,历史零痕迹);reason 只给人看(PromptBlocked 帧)。
    // 自动唤醒回合(subagent 终态/系统输入)只观察,grok 同律。
    let mut hook_context: Vec<String> = Vec::new();
    if let Some(hooks) = loop_.hooks_ref() {
        let typed = queued.subagent_terminal.is_none() && !queued.as_system;
        let cwd_str = loop_.current_cwd().to_string_lossy().to_string();
        let gate = hooks.prompt_gate(&queued.text, typed, &cwd_str).await;
        if let Some(block) = gate.block {
            sink.prompt_blocked(&format!("{}: {}", block.source, block.reason));
            return Next::Abort;
        }
        hook_context = gate.additional_context;
    }
    if let Err(error) = sink.start_turn(turn_id, input_id).await {
        log::error!("[loop] {} start turn failed: {error}", loop_.session_id);
        return Next::Abort;
    }
    if let Err(error) = sink.append_block(crate::session_input::owner_input_block(turn_id, &queued)).await {
        log::error!("[loop] {} append input failed: {error}", loop_.session_id);
        // 中断收口已单点通知终态;这里只清槽排水,严禁二次收口。
        sink.interrupt_turn(turn_id, crate::session_persist::InterruptReason::Crash).await;
        return Next::Abort;
    }
    // 回合开场的 widget 快照汇入本回合(§4):durable 事实,下一回合从历史
    // 逐字节重建(零反转)。
    let widget_context = queued.widget_context.clone();
    // 上下文:SQLite 组装 + 每回合重建的系统提示前缀(不落盘:配置即真相)。
    let snapshot = match sink.snapshot().await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            log::error!(
                "[loop] {} context assembly failed: {error}",
                loop_.session_id
            );
            return Next::FailTurn("context_assembly_failed".to_string(), error.to_string());
        }
    };
    let mut messages = assemble_messages(&loop_.session_id, &snapshot);
    // 跨回合占用播种:上一回合(或上一轮)的实测读数,首轮轮头折叠判定沿用。
    let carried = loop_.last_context();
    if carried.is_some() {
        loop_
            .sm
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .observe_occupancy(carried);
    }
    let cwd = loop_.effective_workspace();
    let spec = loop_.current_spec();
    let system = crate::session_agent::prompt::system_prompt(
        &spec,
        &cwd,
        &loop_.session_id,
        &loop_.port.prompt_routing_entries(),
    );
    messages.insert(
        0,
        Message {
            msg_id: None,
            role: "system".into(),
            name: None,
            content: vec![qaqh_types::ContentBlock::Text { text: system }],
        },
    );
    // ADR-0038:UserPromptSubmit 放行路径的上下文注入(codex 口径);user 角色
    // 承载,与 steer 合并帧同形状。
    for context in &hook_context {
        messages.push(Message {
            msg_id: None,
            role: "user".into(),
            name: None,
            content: vec![qaqh_types::ContentBlock::Text {
                text: format!("[hooks] {context}"),
            }],
        });
    }
    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(runtime) = runtime.as_mut() {
            runtime.messages = messages;
            runtime.hook_context = Vec::new();
            if let Some(widget) = widget_context {
                runtime.widget_contexts.push(widget);
            }
        }
    }
    Next::Input(LoopInput::TurnStarted {
        turn_id: turn_id.clone(),
        input_id: input_id.clone(),
    })
}


/// `ExecuteToolBatch` 执行:PreToolUse 门 → 声明落库 → 波次执行 → 结算回灌。
async fn tool_batch_phase(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    uses: Vec<DeclaredToolUse>,
) -> Next {
    let sink: &dyn SessionSink = loop_.as_ref();
    let round = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map_or(0, |active| active.round)
    };
    // ADR-0038 PreToolUse 门:deny → 调用按失败结算;ask → 强制权限交互;
    // updatedInput → 改写后的入参既是声明事实也是执行入参(declared==executed)。
    // 控制面工具(ask/handoff/session_title)豁免。
    let mut denials: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut asks: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut rewrites: std::collections::HashMap<String, serde_json::Value> =
        std::collections::HashMap::new();
    let hook_cwd = loop_.current_cwd().to_string_lossy().to_string();
    if let Some(hooks) = loop_.hooks_ref() {
        for use_ in &uses {
            if is_control_plane_tool(&use_.tool_name) {
                continue;
            }
            if let Some(gate) = hooks
                .pre_tool_use_gate(&use_.tool_name, use_.input.clone(), &hook_cwd)
                .await
            {
                if let Some(denial) = gate.denial {
                    denials.insert(use_.call_id.as_str().to_string(), format!("{}: {}", denial.source, denial.reason));
                }
                if let Some(reason) = gate.ask_reason {
                    asks.insert(use_.call_id.as_str().to_string(), reason);
                }
                if let Some(updated) = gate.updated_input {
                    rewrites.insert(use_.call_id.as_str().to_string(), updated);
                }
            }
        }
    }
    let effective_uses: Vec<DeclaredToolUse> = uses
        .into_iter()
        .map(|mut use_| {
            if let Some(updated) = rewrites.get(use_.call_id.as_str()) {
                use_.input = updated.clone();
            }
            use_
        })
        .collect();
    if let Err(error) = sink.declare_tool_calls(turn_id, &effective_uses).await {
        return Next::FailTurn(
            RESPONSE_PERSIST_FAILED.to_string(),
            persist_failure_message(&error),
        );
    }
    let cancel_rx = {
        let runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_ref() {
            Some(runtime) => runtime.cancel.subscribe(),
            None => return Next::None,
        }
    };
    let executor: &dyn ToolExecutor = loop_.as_ref();
    let batch = ToolBatch {
        turn_id: turn_id.clone(),
        round,
        uses: effective_uses,
        cancel: cancel_rx,
        hook: HookDirectives {
            denials,
            asks,
            cwd: hook_cwd,
        },
    };
    let outcome = executor.execute_batch(batch).await;
    if let Some((code, message)) = outcome.persist_failure {
        return Next::FailTurn(code, message);
    }
    // 消息流回填:助手消息(含 Responses 回放锚点)在前,tool_messages 随后
    // (与 v4.9 顺序一致,保住前缀缓存字节恒等)。
    {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(runtime) = runtime.as_mut() {
            if let Some(assistant) = runtime.pending_assistant.take() {
                runtime.messages.push(assistant);
            }
            runtime.messages.extend(outcome.model_messages);
        }
    }
    Next::Input(LoopInput::ToolBatchSettled {
        round,
        results: outcome.results,
        handed_off: outcome.handed_off,
    })
}


/// `FoldModelToolOutputs` 执行:折工具结果模型投影 + 看门狗发言
/// (先落成会话事实,再进本轮请求)。
async fn fold_phase(loop_: &Arc<SessionLoop>) {
    let sink: &dyn SessionSink = loop_.as_ref();
    let turn_id = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        sm.active_turn.as_ref().map(|active| active.turn_id.clone())
    };
    let Some(turn_id) = turn_id else { return };
    let (context, threshold_pct) = {
        let sm = loop_.sm.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (context, threshold) = sm
            .active_turn
            .as_ref()
            .map_or((None, 0.0), |active| {
                (active.context.clone(), active.turn_config.auto_compact_threshold)
            });
        (context, crate::handoff::threshold_pct(threshold).unwrap_or(100))
    };
    let Some(context) = context else { return };
    let folded = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match runtime.as_mut() {
            Some(runtime) => fold_tool_results(&mut runtime.messages),
            None => return,
        }
    };
    let text = crate::handoff::forced_reminder(folded, context, threshold_pct);
    // watchdog Input 是 durable 事实,重发会重复注入:Fold 轮失败不进 turn 级
    // 重发预算(状态机已在 Fold 时停用重发)。
    let block = BlockView {
        block_id: BlockId::new(format!("block_{}", ulid::Ulid::generate()))
            .expect("block id is kernel-generated ulid text"),
        turn_id: Some(turn_id.clone()),
        ord: 0,
        kind: BlockKind::User,
        content: ContentRef::Inline { text: text.clone() },
        tool_call_id: None,
        created_at_ms: unix_now_ms().max(0) as u64,
        actor: Some(BlockActor::Api),
        purpose: Some(V3InputPurpose::Interject),
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    };
    if let Err(error) = sink.append_block(block).await {
        log::error!(
            "[loop] {} watchdog input persist failed: {error}",
            loop_.session_id
        );
    }
    push_user_message(loop_, &turn_id, text, None).await;
}


/// `FinishTurn` 执行:合并驱动器侧用量账本 → sink 收口 → 清活动槽与运行态。
async fn finish_turn_phase(
    loop_: &Arc<SessionLoop>,
    turn_id: &TurnId,
    terminal: TurnTerminal,
    usage: Option<UsageInfo>,
) {
    let sink: &dyn SessionSink = loop_.as_ref();
    let side = {
        let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        runtime.as_mut().and_then(|runtime| runtime.side_usage.take())
    };
    let mut merged = usage;
    if let Some(side) = side {
        crate::loop_sm::reducer::add_usage(&mut merged, Some(side));
    }
    // provider-incomplete 的具体文案补齐(状态机输入词表无文案位)。
    let terminal = match terminal {
        TurnTerminal::Failed { code, message } => {
            let reason = {
                let mut runtime = loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                runtime.as_mut().and_then(|runtime| runtime.incomplete_reason.take())
            };
            match reason {
                Some(reason) if code == "provider_incomplete" => TurnTerminal::Failed {
                    code,
                    message: reason,
                },
                _ => TurnTerminal::Failed { code, message },
            }
        }
        other => other,
    };
    sink.finish_turn(turn_id, terminal, merged).await;
    loop_
        .sm
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear_active(turn_id);
    *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    loop_.touch_activity();
}


/// 驱动器侧 Fail-Closed 终态(码,文案由调用方给出),收口后照旧排水队列。
async fn fail_turn_driver(loop_: &Arc<SessionLoop>, turn_id: &TurnId, code: &str, message: &str) {
    finish_turn_phase(
        loop_,
        turn_id,
        TurnTerminal::Failed {
            code: code.to_string(),
            message: message.to_string(),
        },
        None,
    )
    .await;
    // 排水:队首输入直接开新回合(与 v4.9 finish_active 同构)。
    drain_next(loop_).await;
}


/// 开回合持久化失败:撤销活动槽 + 清运行态(无终态事实)。
fn abort_pending_start(loop_: &Arc<SessionLoop>, _turn_id: &TurnId) {
    loop_
        .sm
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .abort_pending_start();
    *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// 排水:队首输入直接开新回合(与 v4.9 finish_active 同构)。
async fn drain_next(loop_: &Arc<SessionLoop>) {
    let Some(mut queued) = loop_.pop_queued_input() else {
        return;
    };
    // 排水即回合边界:QueueOnly 出队时升格为触发(同 ScheduleNextQueuedTurn)。
    if matches!(queued.purpose, qaqh_ringing_v3::InputPurpose::QueueOnly) {
        queued.purpose = qaqh_ringing_v3::InputPurpose::TriggerTurn;
    }
    if loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_none() {
        let trigger = if queued.subagent_terminal.is_none() {
            queued.inter_agent.clone()
        } else {
            None
        };
        let (runtime, _) = TurnRuntime::new(trigger);
        *loop_.runtime.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(runtime);
    }
    loop_.touch_activity();
    let effects = loop_.step_sm(LoopInput::SendInput(queued));
    execute_effects(loop_, effects).await;
}

