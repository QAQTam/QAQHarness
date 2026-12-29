//! `SessionEvent` → `SessionStore` 的 reducer(纯函数)。
//!
//! 同步规则(ADR-0042):快照 `seq` 是**下一个将分配**的互斥上界,所以
//! `store.seq` 记「已收到的最后序号」(`snapshot.seq - 1`),重复帧按
//! `meta.seq <= store.seq` 丢弃;resync 只丢暂态(streaming/arg_stream/尾窗),
//! 已提交状态由快照重灌——**绝不拼接**(拼出来的时间线是错位的假历史)。

use std::collections::HashSet;

use gpui_kit::Context;
use qaqh_protocol::{ActivityState, BlockId, ToolCallId, TurnId, TurnTerminal};
use qaqh_protocol::{
    BlockKind, BlockView, SessionEvent, SessionEventFrame, SessionSnapshot, ToolCallView,
    TurnSummary,
};

use qaqh_gpui_wire::delivery::{DeliveryState, Outbox};

use crate::store::{ArgStream, HandoffSeal, PendingSend, SessionStore};

pub fn apply_snapshot(store: &mut SessionStore, snapshot: SessionSnapshot) {
    store.seq = snapshot.seq.saturating_sub(1);
    store.activity = snapshot.activity;
    store.current_turn_id = None;
    store.title = snapshot.title.clone();
    store.timeline_epoch = snapshot.timeline_epoch;
    store.turns = snapshot.turns;
    store.entries = snapshot.tail_blocks;
    store.entries.sort_by_key(|block| block.ord);
    store.transcript_before_ord = store.entries.first().map(|block| block.ord);
    store.transcript_loading = false;
    store.pinned_compaction = snapshot.pinned_compaction;
    store.tool_mode = snapshot.tool_mode;
    store.backend = snapshot.backend.clone();
    store.acp_options = snapshot.acp_options.clone();
    store.handoff_from_session_id = snapshot.handoff_from.clone();
    store.session_created_at_ms = snapshot.created_at_ms;
    store.expanded_traces.clear();
    store.trace_scroll_handles.clear();
    store.trace_started_at.clear();
    store.trace_elapsed_ms.clear();
    store.turn_started_at.clear();
    store.turn_elapsed_ms.clear();
    store.tools = snapshot.tool_calls;
    store.interactions = snapshot.pending_interactions;
    // 快照替换了交互列表:清掉孤儿 ask 草稿与提示,避免引用悬空的 interaction。
    store.ask_drafts.retain(|(id, _)| {
        store
            .interactions
            .iter()
            .any(|view| &view.interaction_id == id)
    });
    store.ask_hint = None;
    store.subagents = snapshot.subagents;
    store.exec_sessions = snapshot.exec_sessions;
    store.surfaces = snapshot.surfaces;
    store.goal = snapshot.goal;
    if let Some(settings) = store.settings.as_mut() {
        settings.title = snapshot.title;
        settings.workspace_id = snapshot.workspace_id;
        settings.cwd = snapshot.cwd;
        settings.archived = snapshot.archived;
        settings.settings_revision = snapshot.settings_revision;
        settings.model_selection = snapshot.model_selection;
        settings.activity = snapshot.activity;
        settings.tool_mode = snapshot.tool_mode;
        settings.custom_tools = snapshot.custom_tools;
        settings.handoff_from = snapshot.handoff_from;
    }
    settle_outbox_snapshot(&mut store.outbox, &mut store.pending_send, &store.turns);
    clear_transient(store);
    store
        .telemetry_state
        .reset_from_snapshot(&store.entries, &store.turns);
    store.timeline_list.reset(store.entries.len() + 1);
    store.prefetch_blobs();
}

/// 快照重灌后同步交接投影(A 侧倒计时/新鲜封箱仪式 + B 侧新鲜开箱仪式)。
/// 与 `apply_snapshot` 分离以保持纯快照单测无需 `Context`。
pub fn sync_handoff_after_snapshot(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    let latest_facts = store
        .tools
        .iter()
        .rev()
        .filter(|view| view.tool_name == "handoff")
        .find_map(|view| {
            crate::handoff_facts::handoff_facts(view, |content| store.content_text(content))
        });

    if let Some(facts) = latest_facts {
        if !facts.auto_continue && !store.handoff_eager {
            store.handoff_stay = true;
        }
        if facts.sealed {
            let fresh = facts
                .sealed_at_ms
                .is_some_and(|t0| crate::store::now_ms().saturating_sub(t0) < 12_000);
            if fresh
                && !store.handoff_ritual_done.contains(&facts.call_id)
                && !store.handoff_seal_rituals.contains_key(&facts.call_id)
            {
                store
                    .handoff_seal_rituals
                    .insert(facts.call_id.clone(), std::time::Instant::now());
            }
        }
        store.handoff_open = (facts.sealed && facts.planned_open_at_ms.is_some()).then_some(facts);
        arm_handoff_tick(store, cx);
    }

    if store.is_running() {
        arm_trace_tick(store, cx);
    }

    let first_input = store
        .entries
        .iter()
        .position(|block| block.kind == BlockKind::User);
    if let Some(first_input) = first_input
        && let Some(source) = crate::handoff::detect_open_source(store, first_input)
        && source.at_ms > 0
        && crate::store::now_ms().saturating_sub(source.at_ms) < 12_000
        && !store.handoff_open_ritual_done
        && store.handoff_open_ritual.is_none()
    {
        store.handoff_open_ritual = Some(std::time::Instant::now());
    }
}

/// resync:清暂态,已提交状态等待快照重灌。
pub fn clear_transient(store: &mut SessionStore) {
    store.streaming.clear();
    store.stream_pacer.clear();
    store.arg_stream.clear();
    store.output_tail.clear();
    store.exec_output_tail.clear();
    store.provider_retry = None;
}

/// 向上翻页结果合并:更早的块插到时间线前方,工具视图补齐,游标前移。
///
/// 代际失配(`timeline_epoch`)时直接丢弃:服务端已判 `StaleCursor`,壳层会重取快照。
pub fn apply_transcript(store: &mut SessionStore, page: qaqh_protocol::TranscriptPage) {
    store.transcript_loading = false;
    if page.timeline_epoch != store.timeline_epoch {
        return;
    }
    for block in page.blocks {
        upsert_block(store, block);
    }
    for call in page.tool_calls {
        upsert_tool_view(store, call);
    }
    store.transcript_before_ord = page.next_before_ord;
    store.timeline_list.reset(store.entries.len() + 1);
    store.prefetch_blobs();
}

pub fn apply_frame(
    store: &mut SessionStore,
    frame: SessionEventFrame,
    cx: &mut Context<SessionStore>,
) -> bool {
    if frame.meta.seq <= store.seq {
        return false;
    }
    store.seq = frame.meta.seq;
    // 重试态是瞬态展示:任何权威帧(重试帧自身除外)到达即清。
    if !matches!(&frame.event, SessionEvent::ProviderRetrying { .. }) {
        store.provider_retry = None;
    }
    let touches_projection = crate::nav_projection::touches_projection(&frame.event);
    let should_notify = apply_event(store, frame.event, cx);
    for (_, text) in &mut store.output_tail {
        trim_tail(text, store.output_budget);
    }
    for (_, _, text) in &mut store.exec_output_tail {
        trim_tail(text, store.output_budget);
    }
    let allow_head_trim = store.timeline_list.is_following_tail();
    store.enforce_window_budget(allow_head_trim);
    if touches_projection {
        cx.emit(crate::store::SessionNavEvent::Projection {
            projection: crate::nav_projection::SessionProjection::of(store),
        });
    }
    store.prefetch_blobs();
    should_notify
}

fn trim_tail(text: &mut String, budget: usize) {
    if text.len() <= budget {
        return;
    }
    let mut start = text.len() - budget;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}

fn apply_event(
    store: &mut SessionStore,
    event: SessionEvent,
    cx: &mut Context<SessionStore>,
) -> bool {
    let mut should_notify = true;
    let user_block_text = match &event {
        SessionEvent::TimelineAppended { block, .. } if block.kind == BlockKind::User => {
            Some(store.content_text(&block.content))
        }
        _ => None,
    };
    settle_outbox_event(
        &mut store.outbox,
        &mut store.pending_send,
        &event,
        user_block_text.as_deref(),
    );
    match event {
        SessionEvent::ActivityChanged {
            activity,
            current_turn_id,
            ..
        } => {
            store.activity = activity;
            store.current_turn_id = current_turn_id.clone();
            if activity == ActivityState::Running {
                if let Some(turn_id) = current_turn_id {
                    store
                        .turn_started_at
                        .entry(turn_id)
                        .or_insert_with(std::time::Instant::now);
                }
                arm_trace_tick(store, cx);
            }
        }
        SessionEvent::TurnStarted {
            turn_id,
            input_id,
            started_at_ms,
            ..
        } => {
            store
                .turn_started_at
                .entry(turn_id.clone())
                .or_insert_with(std::time::Instant::now);
            upsert_turn(store, turn_id, started_at_ms, |turn| {
                turn.input_id = input_id
            });
            arm_trace_tick(store, cx);
        }
        SessionEvent::TurnPhaseChanged { turn_id, phase, .. } => {
            if let Some(turn) = store.turns.iter_mut().find(|turn| turn.turn_id == turn_id) {
                turn.phase = Some(phase);
            }
        }
        SessionEvent::TurnFinished {
            turn_id,
            terminal,
            usage,
            ..
        } => {
            store.stream_pacer.clear();
            if let Some(started) = store.turn_started_at.remove(&turn_id) {
                store
                    .turn_elapsed_ms
                    .insert(turn_id.clone(), started.elapsed().as_millis() as u64);
            }
            let started_at_ms = store
                .turns
                .iter()
                .find(|turn| turn.turn_id == turn_id)
                .map(|turn| turn.started_at_ms)
                .unwrap_or_default();
            store.telemetry_state.note_turn_finished(&turn_id, &usage);
            upsert_turn(store, turn_id, started_at_ms, |turn| {
                turn.terminal = Some(terminal);
                turn.phase = None;
                turn.usage = Some(usage);
            });
        }
        SessionEvent::ContextUsageObserved { model, usage, .. } => {
            store.telemetry_state.observe_request(model, usage);
            let dock = store.dock.clone();
            let _ = dock.update(cx, |_, cx| cx.notify());
        }
        SessionEvent::AnswerDelta { block_id, text, .. } => {
            append_stream(store, block_id.clone(), BlockKind::Answer, &text);
            arm_trace_tick(store, cx);
            let now = std::time::Instant::now();
            let raw_len = store
                .streaming
                .iter()
                .find(|slot| slot.0 == block_id)
                .map(|slot| slot.2.len())
                .unwrap_or(0);
            let decision = store
                .streaming
                .iter()
                .find(|slot| slot.0 == block_id)
                .map(|slot| store.stream_pacer.on_answer_delta(&block_id, &slot.2, now))
                .unwrap_or(crate::stream_pacer::PaceDecision::CommitNow);
            if store.stream_pacer.has_pending(&block_id, raw_len) {
                arm_stream_pacer_tick(store, cx);
            }
            should_notify = decision == crate::stream_pacer::PaceDecision::CommitNow;
        }
        SessionEvent::ReasoningDelta { block_id, text, .. } => {
            append_stream(store, block_id.clone(), BlockKind::Reasoning, &text);
            arm_trace_tick(store, cx);
            let now = std::time::Instant::now();
            let visible =
                store.uncollapsed_reasoning_active() || store.expanded_thinking.contains(&block_id);
            let raw_len = store
                .streaming
                .iter()
                .find(|slot| slot.0 == block_id)
                .map(|slot| slot.2.len())
                .unwrap_or(0);
            let decision = store
                .streaming
                .iter()
                .find(|slot| slot.0 == block_id)
                .map(|slot| {
                    store
                        .stream_pacer
                        .on_reasoning_delta(&block_id, &slot.2, visible, now)
                })
                .unwrap_or(crate::stream_pacer::PaceDecision::CommitNow);
            if visible && store.stream_pacer.has_pending(&block_id, raw_len) {
                arm_stream_pacer_tick(store, cx);
            }
            should_notify = decision == crate::stream_pacer::PaceDecision::CommitNow;
        }
        SessionEvent::BlockFinal {
            block_id, content, ..
        } => {
            store.streaming.retain(|slot| slot.0 != block_id);
            store.stream_pacer.finish(&block_id);
            if let Some(block) = store
                .entries
                .iter_mut()
                .find(|block| block.block_id == block_id)
            {
                block.content = content;
            }
        }
        SessionEvent::ToolArgumentsDelta {
            tool_call_id,
            tool_name,
            delta,
            lines_added,
            lines_removed,
            target_files,
            preview,
            args_complete,
            ..
        } => {
            arm_trace_tick(store, cx);
            let (description, target_summary) = match preview {
                Some(preview) => (preview.description, preview.target_summary),
                None => (None, None),
            };
            match store
                .arg_stream
                .iter_mut()
                .find(|slot| slot.call_id == tool_call_id)
            {
                Some(slot) => {
                    slot.tool_name = tool_name;
                    slot.text.push_str(&delta);
                    slot.lines = lines_added.zip(lines_removed);
                    slot.target_files = target_files;
                    if description.is_some() {
                        slot.description = description;
                    }
                    if target_summary.is_some() {
                        slot.target_summary = target_summary;
                    }
                    slot.args_complete = args_complete;
                }
                None => store.arg_stream.push(ArgStream {
                    call_id: tool_call_id,
                    tool_name,
                    text: delta,
                    lines: lines_added.zip(lines_removed),
                    target_files,
                    description,
                    target_summary,
                    args_complete,
                }),
            }
        }
        SessionEvent::ToolCallUpdated { call, .. } => {
            arm_trace_tick(store, cx);
            // V3 保证每次都带完整视图:整条替换,不做逐字段合并。
            store
                .arg_stream
                .retain(|slot| slot.call_id != call.tool_call_id);
            crate::window_budget::retain_live_output_tail(&mut store.output_tail, &call);
            upsert_tool_view(store, *call);
        }
        SessionEvent::ToolOutputDelta {
            tool_call_id, text, ..
        } => match store
            .output_tail
            .iter_mut()
            .find(|slot| slot.0 == tool_call_id)
        {
            Some(slot) => slot.1.push_str(&text),
            None => store.output_tail.push((tool_call_id, text)),
        },
        SessionEvent::TimelineAppended { block, .. } => {
            if matches!(block.kind, BlockKind::Answer | BlockKind::Reasoning) {
                store.streaming.retain(|slot| slot.0 != block.block_id);
                store.stream_pacer.finish(&block.block_id);
            }
            store.telemetry_state.observe_block(&block);
            upsert_block(store, *block);
        }
        SessionEvent::TimelineTruncated {
            removed_turn_ids,
            timeline_epoch,
            ..
        } => {
            // 权威集合整枝:回合(输入/正文/工具卡/交互)一并消失;副作用
            // (journal/exec/子代理)不动。无 turn 归属的块无法判定,保守保留。
            store.timeline_epoch = timeline_epoch;
            let removed: HashSet<TurnId> = removed_turn_ids.into_iter().collect();
            let removed_calls: HashSet<ToolCallId> = store
                .tools
                .iter()
                .filter(|tool| {
                    tool.turn_id
                        .as_ref()
                        .is_some_and(|turn_id| removed.contains(turn_id))
                })
                .map(|tool| tool.tool_call_id.clone())
                .collect();
            store.turns.retain(|turn| !removed.contains(&turn.turn_id));
            store.tools.retain(|tool| {
                !tool
                    .turn_id
                    .as_ref()
                    .is_some_and(|turn_id| removed.contains(turn_id))
            });
            store.interactions.retain(|interaction| {
                !interaction
                    .turn_id
                    .as_ref()
                    .is_some_and(|turn_id| removed.contains(turn_id))
            });
            store
                .arg_stream
                .retain(|slot| !removed_calls.contains(&slot.call_id));
            store
                .output_tail
                .retain(|(call_id, _)| !removed_calls.contains(call_id));
            store.entries.retain(|block| {
                block
                    .turn_id
                    .as_ref()
                    .is_none_or(|turn_id| !removed.contains(turn_id))
            });
            store.expanded_traces.clear();
            store
                .telemetry_state
                .reset_from_snapshot(&store.entries, &store.turns);
            store.trace_scroll_handles.clear();
            store.trace_started_at.clear();
            store.trace_elapsed_ms.clear();
            store.timeline_list.reset(store.entries.len() + 1);
        }
        SessionEvent::InteractionRequested { interaction, .. } => {
            let interaction = *interaction;
            match store
                .interactions
                .iter_mut()
                .find(|slot| slot.interaction_id == interaction.interaction_id)
            {
                Some(slot) => *slot = interaction,
                None => store.interactions.push(interaction),
            }
        }
        SessionEvent::InteractionResolved { interaction_id, .. } => {
            store.ask_drafts.retain(|(id, _)| id != &interaction_id);
            store.ask_hint = None;
            store
                .interactions
                .retain(|slot| slot.interaction_id != interaction_id);
        }
        SessionEvent::ExecSessionUpdated { exec, .. } => {
            let exec = *exec;
            if exec.finished {
                store
                    .exec_output_tail
                    .retain(|slot| slot.0 != exec.exec_session_id);
            }
            match store
                .exec_sessions
                .iter_mut()
                .find(|slot| slot.exec_session_id == exec.exec_session_id)
            {
                Some(slot) => *slot = exec,
                None => store.exec_sessions.push(exec),
            }
        }
        SessionEvent::ExecOutputDelta {
            exec_session_id,
            start_offset,
            end_offset,
            text,
            ..
        } => match store
            .exec_output_tail
            .iter_mut()
            .find(|slot| slot.0 == exec_session_id)
        {
            Some(slot) => {
                if start_offset >= slot.1 {
                    slot.1 = end_offset;
                    slot.2.push_str(&text);
                }
            }
            None => store
                .exec_output_tail
                .push((exec_session_id, end_offset, text)),
        },
        // Provider 重试(turn 级运行态陈述):仅展示,任何权威帧到达即清。
        SessionEvent::ProviderRetrying {
            attempt,
            max_attempts,
            delay_ms,
            reason,
            ..
        } => {
            store.provider_retry = Some(crate::store::ProviderRetry {
                attempt,
                max_attempts,
                delay_secs: delay_ms / 1000,
                error: reason,
            });
        }
        SessionEvent::SubagentUpdated { subagent, .. } => {
            match store
                .subagents
                .iter_mut()
                .find(|slot| slot.session_id == subagent.session_id)
            {
                Some(slot) => *slot = subagent,
                None => store.subagents.push(subagent),
            }
        }
        SessionEvent::SessionMetaChanged { title, .. } => {
            store.title = title.clone();
            if let Some(settings) = store.settings.as_mut() {
                settings.title = title;
            }
        }
        SessionEvent::TodosUpdated { todos, .. } => {
            store.todos = crate::store::todos_from(&todos);
        }
        SessionEvent::GoalUpdated { goal, .. } => {
            // 整字段替换;None = 已清除。链根与当前会话双流可能都发,幂等。
            store.goal = goal;
        }
        SessionEvent::PinnedCompactionChanged { summary, .. } => {
            store.pinned_compaction = summary;
        }
        SessionEvent::CatalogChanged { session_id } => {
            let _ =
                store
                    .requests
                    .unbounded_send(qaqh_gpui_wire::bridge::BridgeRequest::ToolCatalog(
                        qaqh_protocol::ToolCatalogRequest::Get { session_id },
                    ));
        }
        SessionEvent::HandoffSealed {
            sealed_session_id,
            successor_session_id,
            turn_id,
            summary,
            at_ms,
            ..
        } => {
            let work_summary = store.content_text(&summary);
            // ADR-0016 纯信息面:双发到封箱线与后继线。
            if sealed_session_id == store.session_id {
                let model_auto = store
                    .tools
                    .iter()
                    .find(|tool| {
                        tool.tool_name == "handoff" && tool.turn_id.as_ref() == Some(&turn_id)
                    })
                    .and_then(|tool| {
                        crate::handoff_facts::handoff_facts(tool, |content| {
                            store.content_text(content)
                        })
                    })
                    .map(|facts| facts.auto_continue)
                    .unwrap_or(true);
                store.handoff_seal = Some(HandoffSeal {
                    sealed_session_id: sealed_session_id.as_str().to_owned(),
                    successor_session_id: successor_session_id.as_str().to_owned(),
                    work_summary: work_summary.clone(),
                    at_ms,
                });
                let should_jump = store.handoff_eager || (!store.handoff_stay && model_auto);
                store.handoff_auto_jump =
                    should_jump.then(|| successor_session_id.as_str().to_owned());
            } else if successor_session_id == store.session_id {
                store.handoff_incoming = Some(crate::handoff::HandoffOpenSource {
                    parent_session_id: sealed_session_id,
                    work_summary,
                    at_ms,
                });
                if at_ms > 0
                    && crate::store::now_ms().saturating_sub(at_ms) < 12_000
                    && !store.handoff_open_ritual_done
                    && store.handoff_open_ritual.is_none()
                {
                    store.handoff_open_ritual = Some(std::time::Instant::now());
                }
            }
        }
        SessionEvent::MemberSessionAdvanced {
            previous_session_id,
            new_session_id,
            ..
        } => {
            // ADR-0053：成员链头推进。正在观看被封箱头时自动切流到后继，
            // 与 HandoffSealed 的 eager-jump 同一机制；roster 刷新由团队页
            // 重新 GetTeam 完成。
            if previous_session_id == store.session_id {
                store.handoff_auto_jump = Some(new_session_id.as_str().to_owned());
            }
        }
        SessionEvent::PromptBlocked { reason, .. } => {
            store.operation_error = Some(format!("输入被 Hook 拦截：{reason}"));
        }
        SessionEvent::SurfaceUpdated { op, .. } => {
            store.apply_surface_op((*op).clone());
        }
        SessionEvent::AcpOptionsUpdated { options, .. } => {
            store.acp_options = Some(options);
        }
        SessionEvent::SessionRemoved { session_id } => {
            store.operation_error = Some("会话已被删除".into());
            cx.emit(crate::store::SessionNavEvent::SessionRemoved { session_id });
        }
        SessionEvent::ResyncRequired { reason, .. } => {
            // 两类真缺口才走这里:清暂态,整份重取快照并由连接属主以新水位重新附着事件流(禁止拼接)。
            // 这是协议内置自愈流程,记诊断而不写入 `operation_error` 打扰用户。
            qaqh_gpui_wire::diagnostics::record(
                "resync_required",
                Some(store.session_id.as_str()),
                Some(&format!("{reason:?}")),
                Some(store.seq),
            );
            store.snapshot_pending = true;
            clear_transient(store);
            let _ = store
                .requests
                .unbounded_send(qaqh_gpui_wire::bridge::BridgeRequest::Refill(
                    store.session_id.clone(),
                ));
        }
    }
    should_notify
}

/// 流式段落发布门控兜底定时器:仅在存在未提交缓冲尾时按 180ms 节拍推进,空载自动退出。
fn arm_stream_pacer_tick(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    if store.stream_pacer.timer_armed {
        return;
    }
    store.stream_pacer.timer_armed = true;
    cx.spawn(async move |entity, cx| {
        loop {
            cx.background_executor()
                .timer(crate::stream_pacer::FALLBACK_FLUSH_INTERVAL)
                .await;
            let keep_going = entity
                .update(cx, |store, cx| {
                    let (committed, still_pending) = store
                        .stream_pacer
                        .flush_due(&store.streaming, std::time::Instant::now());
                    if committed {
                        cx.notify();
                    }
                    if !still_pending {
                        store.stream_pacer.timer_armed = false;
                    }
                    still_pending
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// 过程实时计时 ticker:仅在 `store.is_running()` 时每秒刷新一次界面以驱动「1分22秒」走表,
/// 会话离开 Running 即自动停表退出,空闲零 CPU 消耗。
fn arm_trace_tick(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    if !store.is_running() || store.trace_ticking {
        return;
    }
    store.trace_ticking = true;
    cx.spawn(async move |entity, cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let keep_going = entity
                .update(cx, |store, cx| {
                    let active = store.is_running();
                    if !active {
                        store.trace_ticking = false;
                    }
                    cx.notify();
                    active
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// 倒计时 ticker:纯展示驱动(ADR-0016 §决策 3)——到点停表,不自做任何事;
/// 自动跳转只由 HandoffSealed 权威事件触发,不看本地钟。250ms 节拍,
/// 封箱/到点即停,不常驻。
fn arm_handoff_tick(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    let Some(facts) = &store.handoff_open else {
        return;
    };
    if facts.planned_open_at_ms.unwrap_or(0) <= crate::store::now_ms() {
        return;
    }
    if store.handoff_ticking {
        return;
    }
    store.handoff_ticking = true;
    cx.spawn(async move |entity, cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            let continue_tick = entity
                .update(cx, |store, cx| {
                    let done = store.handoff_seal.is_some()
                        || store.handoff_open.as_ref().is_none_or(|facts| {
                            facts.planned_open_at_ms.unwrap_or(0) <= crate::store::now_ms()
                        });
                    if done {
                        store.handoff_ticking = false;
                    }
                    cx.notify();
                    !done
                })
                .unwrap_or(false);
            if !continue_tick {
                break;
            }
        }
    })
    .detach();
}

/// 工具视图整条替换(V3 `ToolCallUpdated` 每次都给完整视图)。
fn upsert_tool_view(store: &mut SessionStore, call: ToolCallView) {
    match store
        .tools
        .iter_mut()
        .find(|tool| tool.tool_call_id == call.tool_call_id)
    {
        Some(slot) => *slot = call,
        None => store.tools.push(call),
    }
}

fn upsert_turn(
    store: &mut SessionStore,
    turn_id: TurnId,
    started_at_ms: u64,
    update: impl FnOnce(&mut TurnSummary),
) {
    if let Some(turn) = store.turns.iter_mut().find(|turn| turn.turn_id == turn_id) {
        update(turn);
    } else {
        store.turns.push(TurnSummary {
            turn_id,
            input_id: None,
            ordinal: store.turns.len() as u64,
            phase: None,
            terminal: None,
            usage: None,
            started_at_ms,
        });
        update(store.turns.last_mut().expect("just pushed"));
    }
}

/// 块按 `ord` 排序插入(增量到达序不可信);同 `block_id` 幂等替换。
fn upsert_block(store: &mut SessionStore, block: BlockView) {
    if let Some(slot) = store
        .entries
        .iter_mut()
        .find(|slot| slot.block_id == block.block_id)
    {
        *slot = block;
        return;
    }
    let position = store.entries.partition_point(|slot| slot.ord < block.ord);
    store.entries.insert(position, block);
}

/// 流式增量:**追加**(V3 `AnswerDelta`/`ReasoningDelta` 是真增量)。
fn append_stream(store: &mut SessionStore, block_id: BlockId, kind: BlockKind, delta: &str) {
    match store.streaming.iter_mut().find(|slot| slot.0 == block_id) {
        Some(slot) => slot.2.push_str(delta),
        None => store.streaming.push((block_id, kind, delta.to_owned())),
    }
}

/// 终态提示(供 shell 侧渲染复用)。
pub fn terminal_label(terminal: &TurnTerminal) -> String {
    match terminal {
        TurnTerminal::Completed => "已完成".into(),
        TurnTerminal::Failed { code, message } => format!("失败（{code}）：{message}"),
        TurnTerminal::Cancelled { code } => format!("已取消（{code}）"),
        TurnTerminal::Interrupted { code } => format!("已中断（{code}）"),
    }
}

pub(crate) fn settle_outbox_snapshot(
    outbox: &mut Option<Outbox>,
    pending_send: &mut Option<PendingSend>,
    turns: &[TurnSummary],
) {
    let Some(box_state) = outbox.as_mut() else {
        return;
    };
    if !matches!(
        box_state.state,
        DeliveryState::Sending | DeliveryState::Accepted | DeliveryState::Uncertain
    ) {
        return;
    }
    if pending_send.as_ref().is_some_and(|pending| {
        turns
            .iter()
            .any(|turn| turn.input_id.as_ref() == Some(&pending.input_id))
    }) {
        box_state.state = DeliveryState::Succeeded;
        box_state.detail.clear();
        *pending_send = None;
    }
}

pub(crate) fn settle_outbox_event(
    outbox: &mut Option<Outbox>,
    pending_send: &mut Option<PendingSend>,
    event: &SessionEvent,
    user_block_text: Option<&str>,
) {
    let Some(box_state) = outbox.as_mut() else {
        return;
    };
    if !matches!(
        box_state.state,
        DeliveryState::Sending | DeliveryState::Accepted | DeliveryState::Uncertain
    ) {
        return;
    }
    match event {
        SessionEvent::TurnStarted { input_id, .. } => {
            let matched = match (input_id.as_ref(), pending_send.as_ref()) {
                (Some(ev_id), Some(pending)) => ev_id == &pending.input_id,
                (None, _) => true,
                (Some(_), None) => true,
            };
            if matched {
                let was_accepted = box_state.state == DeliveryState::Accepted;
                box_state.state = DeliveryState::Succeeded;
                box_state.detail.clear();
                if was_accepted {
                    *pending_send = None;
                }
            }
        }
        SessionEvent::TimelineAppended { block, .. } if block.kind == BlockKind::User => {
            if let (Some(text), Some(pending)) = (user_block_text, pending_send.as_ref())
                && text.trim() == pending.text.trim()
            {
                let was_accepted = box_state.state == DeliveryState::Accepted;
                box_state.state = DeliveryState::Succeeded;
                box_state.detail.clear();
                if was_accepted {
                    *pending_send = None;
                }
            }
        }
        SessionEvent::TurnFinished { .. } => {
            box_state.state = DeliveryState::Succeeded;
            box_state.detail.clear();
            *pending_send = None;
        }
        SessionEvent::PromptBlocked { reason, .. } => {
            box_state.state = DeliveryState::Rejected;
            box_state.detail = reason.clone();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{InputId, SessionId, UsageInfo};

    fn sample_pending(id: &str, text: &str) -> PendingSend {
        PendingSend {
            input_id: InputId::new(id).expect("valid input id"),
            text: text.to_string(),
            attachments: Vec::new(),
            images: Vec::new(),
        }
    }

    #[test]
    fn turn_started_confirms_accepted_outbox_and_clears_pending() {
        let mut outbox = Some(Outbox {
            command_id: "cmd-1".into(),
            state: DeliveryState::Accepted,
            detail: String::new(),
        });
        let mut pending = Some(sample_pending("inp-1", "nihao"));
        let event = SessionEvent::TurnStarted {
            session_id: SessionId::new("s1").expect("sid"),
            turn_id: TurnId::new("t1").expect("tid"),
            input_id: Some(InputId::new("inp-1").expect("inp")),
            started_at_ms: 1,
        };
        settle_outbox_event(&mut outbox, &mut pending, &event, None);
        assert_eq!(
            outbox.as_ref().map(|o| o.state),
            Some(DeliveryState::Succeeded)
        );
        assert!(pending.is_none());
    }

    #[test]
    fn turn_finished_confirms_stuck_accepted_outbox_even_if_input_id_differs() {
        let mut outbox = Some(Outbox {
            command_id: "cmd-1".into(),
            state: DeliveryState::Accepted,
            detail: String::new(),
        });
        let mut pending = Some(sample_pending("inp-1", "nihao"));
        let event = SessionEvent::TurnFinished {
            session_id: SessionId::new("s1").expect("sid"),
            turn_id: TurnId::new("t1").expect("tid"),
            terminal: TurnTerminal::Completed,
            usage: UsageInfo::default(),
        };
        settle_outbox_event(&mut outbox, &mut pending, &event, None);
        assert_eq!(
            outbox.as_ref().map(|o| o.state),
            Some(DeliveryState::Succeeded)
        );
        assert!(pending.is_none());
    }

    #[test]
    fn early_turn_started_before_rpc_ack_keeps_pending_until_ack_clears_composer() {
        let mut outbox = Some(Outbox::new("cmd-1"));
        let mut pending = Some(sample_pending("inp-1", "nihao"));
        let event = SessionEvent::TurnStarted {
            session_id: SessionId::new("s1").expect("sid"),
            turn_id: TurnId::new("t1").expect("tid"),
            input_id: Some(InputId::new("inp-1").expect("inp")),
            started_at_ms: 1,
        };
        settle_outbox_event(&mut outbox, &mut pending, &event, None);
        assert_eq!(
            outbox.as_ref().map(|o| o.state),
            Some(DeliveryState::Succeeded)
        );
        assert!(pending.is_some());
    }

    #[test]
    fn snapshot_heals_accepted_outbox_when_turn_input_id_is_present() {
        let mut outbox = Some(Outbox {
            command_id: "cmd-1".into(),
            state: DeliveryState::Accepted,
            detail: String::new(),
        });
        let mut pending = Some(sample_pending("inp-1", "nihao"));
        let turns = vec![TurnSummary {
            turn_id: TurnId::new("t1").expect("tid"),
            input_id: Some(InputId::new("inp-1").expect("inp")),
            ordinal: 1,
            phase: None,
            terminal: Some(TurnTerminal::Completed),
            usage: None,
            started_at_ms: 10,
        }];
        settle_outbox_snapshot(&mut outbox, &mut pending, &turns);
        assert_eq!(
            outbox.as_ref().map(|o| o.state),
            Some(DeliveryState::Succeeded)
        );
        assert!(pending.is_none());
    }

    #[test]
    fn prompt_blocked_marks_outbox_rejected() {
        let mut outbox = Some(Outbox {
            command_id: "cmd-1".into(),
            state: DeliveryState::Accepted,
            detail: String::new(),
        });
        let mut pending = Some(sample_pending("inp-1", "nihao"));
        let event = SessionEvent::PromptBlocked {
            session_id: SessionId::new("s1").expect("sid"),
            reason: "blocked by hook".into(),
        };
        settle_outbox_event(&mut outbox, &mut pending, &event, None);
        assert_eq!(
            outbox.as_ref().map(|o| o.state),
            Some(DeliveryState::Rejected)
        );
        assert_eq!(
            outbox.as_ref().map(|o| o.detail.as_str()),
            Some("blocked by hook")
        );
    }
}
