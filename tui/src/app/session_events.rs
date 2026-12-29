//! 会话事件帧分派与挂起交互（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

impl App {
    // ───────────────────────── 会话事件（RingingV3 单流） ─────────────────────────

    /// 一条权威会话事件帧（单会话单 `seq`）。
    ///
    /// 游标（[`session::EventCursor`]）负责单调去重与 resync 闸；事件本体按 V3
    /// 词表分派。`ResyncRequired` 是**普通事件**（协议原语），收到即关闸并重取快照
    /// ——绝不在旧代际上继续拼接增量。
    pub(super) fn handle_event_frame(&mut self, session_id: String, frame: SessionEventFrame) {
        if let SessionEvent::ResyncRequired {
            reason,
            timeline_epoch,
            ..
        } = &frame.event
        {
            let delay = if let Some(sess) = self.sessions.get_mut(&session_id) {
                sess.cursor.require_resync(*timeline_epoch);
                sess.cursor.resync_backoff()
            } else {
                Duration::ZERO
            };
            log::warn!("session {session_id} requires resync: {reason:?}");
            self.toast(
                NoticeLevel::Warn,
                format!("会话 {session_id} 需要重同步，已重取快照"),
            );
            // 先停掉已失效的事件流，等 `Bootstrap` 拿到权威水位 `snapshot.seq` 后再续订；
            // 严禁硬传 `0` 抢跑重连（回放尾淘汰后会直接引发 0ms CursorGap 活锁风暴）。
            self.runtime.stop_stream(&session_id);
            self.spawn_bootstrap_after(session_id, delay);
            return;
        }
        let accepted = self
            .sessions
            .get_mut(&session_id)
            .is_some_and(|sess| sess.cursor.accept(&frame));
        if !accepted {
            log::debug!(
                "drop event seq={} for {session_id}: below watermark or awaiting resync",
                frame.meta.seq
            );
            return;
        }
        self.handle_session_event(session_id, frame.event);
    }

    /// 按权威 `SessionEvent` 词表分派。
    ///
    /// **ingress 必须响**（B3 纪律延续）：每个分支要么消费、要么显式注释为何忽略。
    pub(super) fn handle_session_event(&mut self, session_id: String, event: SessionEvent) {
        match &event {
            // ── transcript 家族：reducer 改模型，随后做 UI 旁路记账 ──
            SessionEvent::TimelineAppended { .. }
            | SessionEvent::AnswerDelta { .. }
            | SessionEvent::ReasoningDelta { .. }
            | SessionEvent::BlockFinal { .. }
            | SessionEvent::ToolCallUpdated { .. }
            | SessionEvent::ToolArgumentsDelta { .. }
            | SessionEvent::ToolOutputDelta { .. } => {
                let mut todo_refresh = false;
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    // 流式指示器跟随工具事件（V3 事件携带工具名）。
                    match &event {
                        SessionEvent::ToolCallUpdated { call, .. } => {
                            if let Some(s) = sess.streaming.as_mut() {
                                s.phase = match call.status {
                                    crate::protocol::ToolCallStatus::AwaitingInteraction
                                    | crate::protocol::ToolCallStatus::Running => {
                                        StreamPhase::ToolCalling
                                    }
                                    _ => StreamPhase::Answering,
                                };
                                s.tool_name = Some(call.tool_name.clone());
                            }
                            if !session::tool_is_terminal(call.status)
                                && crate::ui::v2::transcript::is_todo_tool(&call.tool_name)
                            {
                                todo_refresh = false;
                            }
                        }
                        SessionEvent::ToolArgumentsDelta { tool_name, .. } => {
                            if let Some(s) = sess.streaming.as_mut() {
                                s.phase = StreamPhase::ToolCalling;
                                s.tool_name = Some(tool_name.clone());
                            }
                        }
                        _ => {}
                    }
                    conversation_transcript::apply_event(sess, &event);
                    // 工具终态：todo 工具收口后刷新任务板。
                    if let SessionEvent::ToolCallUpdated { call, .. } = &event
                        && session::tool_is_terminal(call.status)
                        && crate::ui::v2::transcript::is_todo_tool(&call.tool_name)
                    {
                        todo_refresh = true;
                    }
                    // `Input` 块兜着回合的 user_text：吸顶 pin 在这里兑现
                    // （V3 时序：TurnStarted 先到、Input 块后到）。
                    if let SessionEvent::TimelineAppended { block, .. } = &event
                        && block.kind == BlockKind::User
                        && let Some(turn_id) = block.turn_id.as_ref()
                    {
                        let turn_id = turn_id.as_str().to_owned();
                        let turn_text = sess
                            .timeline
                            .turns
                            .iter()
                            .find(|turn| turn.turn_id == turn_id)
                            .map(|turn| turn.user_text.clone())
                            .unwrap_or_default();
                        if !turn_text.is_empty()
                            && sess.pending_user_pin.as_deref() == Some(turn_text.as_str())
                        {
                            sess.pending_user_pin = None;
                            sess.pinned_user_turn = Some(turn_id);
                            sess.scroll.follow = false;
                            sess.scroll.tween = None;
                        }
                    }
                    if matches!(
                        event,
                        SessionEvent::ToolCallUpdated { .. } | SessionEvent::BlockFinal { .. }
                    ) {
                        sync_streaming_from_timeline(sess);
                    }
                }
                if todo_refresh {
                    self.fetch_todos(session_id.clone());
                }
                let content_ids = conversation_transcript::content_ids_from_event(&event);
                if !content_ids.is_empty() {
                    self.download_transcript_contents(session_id.clone(), content_ids);
                }
                self.redraw_requested = true;
            }
            // ── 回合生命周期 ──
            SessionEvent::TurnStarted { turn_id, .. } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                conversation_transcript::apply_event(sess, &event);
                sess.streaming = Some(session::StreamingState {
                    turn_id: turn_id.as_str().to_string(),
                    phase: StreamPhase::Thinking,
                    round_num: 0,
                    tool_name: None,
                    armed_at: Instant::now(),
                });
                sess.last_error = None;
                // 吸顶 pin 等 Input 块兑现；此处只保证跟随。
                if sess.pending_user_pin.is_none() && sess.pinned_user_turn.is_none() {
                    sess.scroll.follow = true;
                    sess.scroll.offset = 0;
                }
                self.redraw_requested = true;
            }
            SessionEvent::TurnFinished {
                turn_id,
                terminal,
                usage,
                ..
            } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                // transcript 先封口（终态单调落进模型：任一侧丢失都不允许把 UI
                // 永久钉在 working）。
                conversation_transcript::apply_event(sess, &event);
                session::streaming_done(sess, Some(turn_id.as_str()));
                session::accumulate_turn_usage(&mut sess.usage_totals, usage);
                sess.usage = Some(usage.clone());
                if let TurnTerminal::Failed { code, message } = terminal {
                    sess.last_error = Some(crate::app::transcript_view::TimelineFailure {
                        code: code.clone(),
                        message: message.clone(),
                        retryable: false,
                        recovery_hint: None,
                    });
                }
                sess.last_turn_finished = Some((turn_id.as_str().to_owned(), now_unix_ms()));
                sync_streaming_from_timeline(sess);
                self.redraw_requested = true;
            }
            SessionEvent::TurnPhaseChanged { .. } => {
                // 非终态 phase（waiting_user/cancelling）已由权威 `ActivityChanged`
                // 与挂起面板表达；流式指示器由模型收敛负责。
            }
            SessionEvent::ContextUsageObserved { usage, .. } => {
                // 单次请求用量（上下文占用/吐字速率的分母）：只服务 HUD 表盘，
                // 不进 transcript、不参与累计（累计只认 `TurnFinished`）。
                if let Some(sess) = self.sessions.get_mut(&session_id)
                    && sess.usage.as_ref() != Some(usage)
                {
                    sess.usage = Some(usage.clone());
                    self.redraw_requested = true;
                }
            }
            // ── 活动状态 ──
            SessionEvent::ActivityChanged {
                activity,
                current_turn_id: _,
                ..
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.activity = Some(*activity);
                }
                self.activity_cache.insert(session_id.clone(), *activity);
                if *activity == ActivityState::WaitingUser && !self.tabs.contains(&session_id) {
                    self.toast(NoticeLevel::Warn, format!("会话 {session_id} 等待输入"));
                }
                self.redraw_requested = true;
            }
            // ── 交互（permission / ask 统一交互面）──
            SessionEvent::InteractionRequested { interaction, .. } => {
                let interaction_id = interaction.interaction_id.as_str().to_owned();
                let requested = self.sessions.get_mut(&session_id).is_some_and(|sess| {
                    sess.cursor.note_interaction(interaction_id.as_str())
                });
                if requested {
                    self.request_interaction(session_id, interaction.as_ref().clone());
                }
            }
            SessionEvent::InteractionResolved {
                interaction_id, ..
            } => {
                let known = self
                    .sessions
                    .get_mut(&session_id)
                    .is_some_and(|sess| sess.cursor.resolve_interaction(interaction_id.as_str()));
                if known {
                    self.clear_interaction(&session_id, interaction_id.as_str());
                }
            }
            // ── 子代理 ──
            SessionEvent::SubagentUpdated { subagent, .. } => {
                let child = subagent.session_id.as_str().to_owned();
                if matches!(
                    subagent.status,
                    crate::protocol::TeamAgentStatus::Completed
                        | crate::protocol::TeamAgentStatus::Errored
                        | crate::protocol::TeamAgentStatus::Shutdown
                ) {
                    // 终态：只停 live 订阅；roster 仍以 `SessionRequest::GetTeam` 为权威。
                    self.untrack_subagent(&child);
                } else {
                    // 快照/增量不是 roster 权威，但它是「子会话已存在、应该在
                    // TeamOverview/tool-card 追赶上来之前先 attach」的可靠早期信号。
                    self.ensure_subagent_tracked(&session_id, &child);
                    self.apply_child_residency_hint(&child, subagent.residency);
                    self.fetch_team(session_id.clone());
                }
            }
            // ── meta ──
            SessionEvent::SessionMetaChanged { title, .. } => {
                if let Some(title) = title {
                    if let Some(sess) = self.sessions.get_mut(&session_id) {
                        sess.title = Some(title.clone());
                    }
                    self.session_list_at = None;
                    self.redraw_requested = true;
                }
            }
            // ── 执行会话（ADR-0087 阶段一）：快照/增量喂底部尾窗面板 ──
            SessionEvent::ExecSessionUpdated { exec, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.exec_panel.upsert_snapshot(exec);
                }
                self.redraw_requested = true;
            }
            SessionEvent::ExecOutputDelta {
                exec_session_id,
                start_offset,
                end_offset,
                text,
                spilled,
                ..
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.exec_panel.append_delta(
                        exec_session_id.as_str(),
                        *start_offset,
                        *end_offset,
                        text.as_str(),
                        *spilled,
                    );
                }
                self.redraw_requested = true;
            }
            // ── 硬截断（ADR-0015 前的 timeline 回滚）──
            SessionEvent::TimelineTruncated {
                removed_turn_ids,
                timeline_epoch,
                ..
            } => {
                // 内核已把 from_turn_id 起(含)的整段历史从事实源删除。客户端按权威
                // `removed_turn_ids` 整枝本地视图——集合是内核算出的，客户端不得
                // 自行按顺序推断。
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                sess.cursor.set_timeline_epoch(*timeline_epoch);
                sess.timeline.turns.retain(|turn| {
                    !removed_turn_ids
                        .iter()
                        .any(|id| id.as_str() == turn.turn_id.as_str())
                });
                // 指向已整枝回合的旁路口账一并失效，否则滚动 pin / working
                // 指示器会钉在一条已经不存在的回合上。
                let pinned_removed = sess
                    .pinned_user_turn
                    .as_deref()
                    .is_some_and(|id| removed_turn_ids.iter().any(|r| r.as_str() == id));
                if pinned_removed {
                    sess.pinned_user_turn = None;
                    sess.pending_user_pin = None;
                }
                let streaming_removed = sess
                    .streaming
                    .as_ref()
                    .is_some_and(|s| removed_turn_ids.iter().any(|r| r.as_str() == s.turn_id));
                if streaming_removed {
                    sess.streaming = None;
                }
                // 整枝后 fullscreen transcript 行缓存按代重建。
                sess.timeline.rebaseline_epoch =
                    sess.timeline.rebaseline_epoch.saturating_add(1);
                self.redraw_requested = true;
            }
            SessionEvent::GoalUpdated { goal, .. } => {
                // ADR-0015：会话目标变化（set/迁移/记账/清除）。状态行 goal 段只
                // 读这里。记账帧频率高，只重绘不 toast。
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.goal = goal.clone();
                }
                self.redraw_requested = true;
            }
            SessionEvent::HandoffSealed { .. } => {
                // ADR-0016：内核 fork 完成的纯信息广播（双发：封箱线与后继线）。
                // TUI 不跟踪工作链血缘，后继会话由 `SessionRequest::List` 接入。
                log::debug!("handoff sealed for {session_id}");
            }
            SessionEvent::MemberSessionAdvanced {
                previous_session_id,
                new_session_id,
                ..
            } => {
                // ADR-0053：成员链头推进。观测焦点自动切到后继会话并重新拉取
                // roster；封箱头的 live 订阅即刻停止，绝不双挂。
                self.apply_member_head_advanced(
                    previous_session_id.as_str(),
                    new_session_id.as_str(),
                );
            }
            SessionEvent::ProviderRetrying {
                attempt,
                max_attempts,
                delay_ms,
                reason,
                ..
            } => {
                // gate 侧重试的瞬态旁路帧。TUI 无重试 HUD 投影，显式忽略、只留日志
                // （B3 纪律）——不发 watermark 之外的本地状态。
                log::info!(
                    "provider retrying for {session_id}: attempt {attempt}/{max_attempts} in {delay_ms}ms ({reason})"
                );
            }
            SessionEvent::PinnedCompactionChanged { .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    conversation_transcript::apply_event(sess, &event);
                }
                self.redraw_requested = true;
            }
            SessionEvent::CatalogChanged { .. } => {
                // 工具目录变更：前端据此重取 `ToolCatalogRequest::Get`。本仓的工具
                // 面板以 timeline 工具卡为准，目录只用于名称/风险提示，忽略即可。
                log::debug!("tool catalog changed for {session_id}");
            }
            SessionEvent::PromptBlocked { reason, .. } => {
                // hook 拒了这次输入：不入库、不建回合、不进上下文。吞掉它 =
                // 用户输入凭空消失且零回执，所以这条必须显式 toast。
                log::info!("prompt blocked for {session_id}: {reason}");
                self.toast(
                    NoticeLevel::Error,
                    format!("hook 拦下本次输入：{}", reason.replace('\n', " ")),
                );
            }
            SessionEvent::SessionRemoved { .. } => {
                self.toast(NoticeLevel::Warn, format!("会话 {session_id} 已被删除"));
                self.tabs.retain(|tab| tab != &session_id);
                self.sessions.remove(&session_id);
                self.sync_tracked();
                self.redraw_requested = true;
            }
            SessionEvent::SurfaceUpdated { op, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    crate::ui::v2::a2ui::apply_surface_op(&mut sess.surfaces, (**op).clone());
                }
                self.redraw_requested = true;
            }
            SessionEvent::AcpOptionsUpdated { .. } => {
                // TUI 不渲染 ACP 动态选项控件；重取快照时由 SessionSnapshot 权威同步。
            }
            SessionEvent::TodosUpdated { todos, .. } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.todos = Some((**todos).clone());
                }
                self.redraw_requested = true;
            }
            SessionEvent::ResyncRequired { .. } => {
                // 已在 `handle_event_frame` 入口处理（关闸 + 重取快照）。
            }
        }
    }

    /// 权威 `InteractionView` → 本仓挂起面板。
    ///
    /// V3 把审批详情与 Ask 题目都做成**结构化字段**随交互帧下发，本仓不再取正文
    /// 内容、不再解析 JSON——面板弹出路径没有「正文取不到」这条失败分支。
    pub(super) fn request_interaction(&mut self, session_id: String, interaction: InteractionView) {
        let interaction_id = interaction.interaction_id.as_str().to_owned();
        let call_id = interaction
            .tool_call_id
            .as_ref()
            .map(|id| id.as_str().to_owned());
        if self.suppressed_interactions.contains(&interaction_id)
            || call_id
                .as_deref()
                .is_some_and(|call_id| self.suppressed_interactions.contains(call_id))
        {
            return;
        }
        if self.has_pending_interaction(&session_id, &interaction_id, call_id.as_deref()) {
            return;
        }
        let kind = interaction.kind;
        match kind {
            InteractionKind::Permission => {
                let Some(view) = interaction.permission.as_ref() else {
                    log::warn!(
                        "interaction {interaction_id} for {session_id}: permission without details"
                    );
                    self.toast(NoticeLevel::Warn, "审批请求缺少结构化详情，面板未弹出");
                    return;
                };
                let Some(call_id) = call_id else {
                    log::warn!(
                        "interaction {interaction_id} for {session_id}: permission without call id"
                    );
                    return;
                };
                let panel = PermissionPanel::from_request_view(&interaction_id, &call_id, view);
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.restore_permission_from_snapshot(panel);
                }
            }
            InteractionKind::Ask => {
                let (mode, questions) = ask_panel_from_view(&interaction);
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.pending_ask = Some(AskPanel::new(interaction_id, mode, questions));
                    sess.scroll.follow = true;
                }
            }
            InteractionKind::Auth => {
                let msg = if let Some(auth) = interaction.auth.as_ref() {
                    format!(
                        "{} 登录：请打开 {} 输入验证码 {}",
                        auth.provider, auth.verification_uri, auth.user_code
                    )
                } else {
                    interaction.body.clone()
                };
                self.toast(NoticeLevel::Info, msg);
            }
        }
        self.redraw_requested = true;
    }

    pub(super) fn has_pending_interaction(
        &self,
        session_id: &str,
        interaction_id: &str,
        call_id: Option<&str>,
    ) -> bool {
        self.sessions.get(session_id).is_some_and(|sess| {
            sess.pending_ask
                .as_ref()
                .is_some_and(|panel| panel.interaction_id == interaction_id)
                || call_id.is_some_and(|call_id| {
                    sess.pending_permissions
                        .iter()
                        .any(|panel| panel.tool_call_id == call_id)
                })
        })
    }

    /// 大内容按哈希取回（有界预览，避免整块工具输出一次性进 TUI 内存）。
    pub(super) fn download_transcript_contents(
        &mut self,
        session_id: String,
        content_ids: impl IntoIterator<Item = String>,
    ) {
        let Some(sess) = self.sessions.get_mut(&session_id) else {
            return;
        };
        let requested: Vec<_> = content_ids
            .into_iter()
            .filter(|content_id| {
                !sess.transcript_content.contains_key(content_id)
                    && sess.pending_transcript_content.insert(content_id.clone())
            })
            .collect();
        if requested.is_empty() {
            return;
        }
        self.spawn_api(move |api, tx| async move {
            use futures::StreamExt;
            futures::stream::iter(requested)
                .map(|content_id| {
                    let api = api.clone();
                    let tx = tx.clone();
                    let session_id = session_id.clone();
                    async move {
                        let result = match crate::protocol::ContentHash::from_hex(&content_id) {
                            Ok(hash) => api
                                .fetch_content(&hash)
                                .await
                                .map(api::transcript_content_preview),
                            Err(error) => Err(error.to_string()),
                        };
                        let _ = tx.send(AppMsg::Action(ActionResult::Content {
                            session_id,
                            content_id,
                            result,
                        }));
                    }
                })
                .buffer_unordered(8)
                .collect::<Vec<_>>()
                .await;
        });
    }

    /// 交互 resolved / dismissed：按 `interaction_id` 清对应挂起面板。
    pub(super) fn clear_interaction(&mut self, session_id: &str, interaction_id: &str) {
        let Some(sess) = self.sessions.get_mut(session_id) else {
            return;
        };
        if sess
            .pending_ask
            .as_ref()
            .is_some_and(|p| p.interaction_id == interaction_id)
        {
            sess.pending_ask = None;
        }
    }


    pub(super) fn restore_pending_interaction(&mut self, session_id: String, interaction: InteractionView) {
        self.request_interaction(session_id, interaction);
    }
}
