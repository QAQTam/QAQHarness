//! 后台 `ActionResult` 落地（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

impl App {
    // ───────────────────────── 后台结果 ─────────────────────────

    pub(super) fn handle_action(&mut self, action: ActionResult) {
        match action {
            ActionResult::Bootstrap { session_id, result } => {
                let snapshot = match result {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        self.toast(
                            NoticeLevel::Error,
                            format!("快照拉取失败[{session_id}]：{error}"),
                        );
                        return;
                    }
                };
                let transcript_content_ids =
                    conversation_transcript::content_ids_from_snapshot(&snapshot);
                let pending_interactions = snapshot.pending_interactions.clone();
                let subagents: Vec<String> = snapshot
                    .subagents
                    .iter()
                    .filter(|subagent| {
                        !matches!(
                            subagent.status,
                            crate::protocol::TeamAgentStatus::Completed
                                | crate::protocol::TeamAgentStatus::Errored
                                | crate::protocol::TeamAgentStatus::Shutdown
                        )
                    })
                    .map(|subagent| subagent.session_id.as_str().to_owned())
                    .collect();
                let activity = snapshot.activity;
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                // 游标先接管水位（快照是权威基线），再由 UI 投影消费同一快照；
                // 后续事件只经游标放行。
                let was_awaiting_resync = sess.cursor.awaiting_resync;
                sess.cursor.rebaseline(&snapshot);
                sess.cursor.reset_interactions();
                let first_load = !sess.ready;
                let was_follow = sess.scroll.follow;
                conversation_transcript::apply_snapshot(sess, &snapshot);
                // 吸顶 pin 兑现：快照里已经有对应回合的 user 文本时立即绑定。
                if let Some(text) = &sess.pending_user_pin
                    && let Some(turn) = sess
                        .timeline
                        .turns
                        .iter()
                        .rev()
                        .find(|turn| turn.user_text == *text)
                {
                    sess.pinned_user_turn = Some(turn.turn_id.clone());
                    sess.pending_user_pin = None;
                }
                if sess.pinned_user_turn.as_ref().is_some_and(|id| {
                    !sess.timeline.turns.iter().any(|turn| turn.turn_id == *id)
                }) {
                    sess.pinned_user_turn = None;
                }
                if (first_load || was_follow)
                    && sess.pinned_user_turn.is_none()
                    && sess.pending_user_pin.is_none()
                {
                    sess.scroll.follow = true;
                    sess.scroll.offset = 0;
                }
                // Snapshot 的活动状态与实时事件同一口径（working 收敛）。
                sync_streaming_from_timeline(sess);
                sess.conversation = Some(session::conversation_cache_from_snapshot(&snapshot));
                self.apply_child_activity_hint(&session_id, activity);
                // 快照的 `pending_interactions` 是 daemon 维护的未决集合：快照水位
                // 会跳过「快照中已经挂起」的事实，面必须从这里补。
                for interaction in pending_interactions {
                    self.restore_pending_interaction(session_id.clone(), interaction);
                }
                for child in subagents {
                    self.ensure_subagent_tracked(&session_id, &child);
                }
                // 快照落地是首屏草稿**最常见**的就绪点，在这里补发。
                self.maybe_autosend_pending_prompt(&session_id);
                if !transcript_content_ids.is_empty() {
                    self.download_transcript_contents(session_id.clone(), transcript_content_ids);
                }
                if was_awaiting_resync && self.tracked_session_ids.contains(&session_id) {
                    self.runtime.restart_stream(&session_id, snapshot.seq);
                }
                self.redraw_requested = true;
            }
            ActionResult::Workspaces { result } => {
                self.workspaces_fetching = false;
                match result {
                    Ok(entries) => {
                        // 空注册表 = 旧 daemon / 全未分组：管理台按平面列表退化。
                        self.workspaces = entries;
                        self.redraw_requested = true;
                    }
                    Err(e) => {
                        // 保留上一次快照，静默降级（管理台可用性不受影响）；
                        // 失败原因只进日志，不刷 toast 打断浏览。
                        log::warn!("workspace.list 失败: {e}");
                    }
                }
            }
            ActionResult::WorkspaceAck { label, result } => {
                match result {
                    Ok(()) => {
                        // 注册表归属/路径变了：注册表与会话列表都要重拉
                        //（workspace_id 是 session.list 条目的权威字段）。
                        self.fetch_workspaces();
                        self.session_list_at = None;
                        self.fetch_session_list();
                        self.toast(NoticeLevel::Info, format!("{label}成功"));
                    }
                    Err(e) => self.toast(NoticeLevel::Error, format!("{label}失败：{e}")),
                }
            }
            ActionResult::SessionCreated(result) => match result {
                Ok(summary) => {
                    let created = summary.session_id.as_str().to_owned();
                    if !self.tabs.contains(&created) {
                        self.open_session_tab(&created);
                        self.pending_creates.clear();
                        self.transfer_pending_initial_prompt();
                        self.toast(NoticeLevel::Info, format!("新会话已创建 {created}"));
                    }
                }
                Err(error) => {
                    // 拒绝是终态：不撤销 pending create 的话，状态栏的
                    // `· creating…` 会一直挂到超时，用户以为还在创建。
                    self.abort_pending_create(format!("新建会话: {error}"));
                }
            },
            ActionResult::Ack {
                session_id,
                label,
                result,
            } => match result {
                Ok(()) => {
                    if label == "发送" {
                        if let Some(session_id) = session_id.as_deref()
                            && self
                                .last_rejected_send
                                .as_ref()
                                .is_some_and(|(stashed, _)| stashed == session_id)
                        {
                            self.last_rejected_send = None;
                        }
                    }
                }
                Err(error) => {
                    if session_id.is_none() {
                        self.abort_pending_create(format!("{label}: {error}"));
                        return;
                    }
                    // 发送失败：本地乐观 pin 必须解开，草稿由调用方回填。
                    if label == "发送"
                        && let Some(sess) =
                            session_id.as_ref().and_then(|id| self.sessions.get_mut(id))
                    {
                        sess.pending_user_pin = None;
                        sess.pinned_user_turn = None;
                    }
                    self.toast(NoticeLevel::Error, format!("{label}: {error}"));
                }
            },
            ActionResult::Page { session_id, result } => {
                let Some(sess) = self.sessions.get_mut(&session_id) else {
                    return;
                };
                sess.loading_older = false;
                // 先算出要下载的内容（借用期内不能碰 `self`），出借用后再发请求。
                let mut stale_error: Option<String> = None;
                let mut content_ids = HashSet::new();
                match result {
                    Ok(page) => {
                        let cache = sess.transcript_content.clone();
                        sess.timeline.prepend_page(&page, &cache);
                        content_ids = conversation_transcript::content_ids_from_page(&page);
                    }
                    Err(error) => {
                        // `StaleCursor`：时间线代际变了，必须重取快照（绝不拼接）。
                        stale_error = Some(error);
                    }
                }
                if let Some(error) = stale_error {
                    log::warn!("transcript page failed for {session_id}: {error}");
                    self.toast(
                        NoticeLevel::Warn,
                        format!("更早回合取回失败（{error}），已重取快照"),
                    );
                    self.spawn_bootstrap(session_id);
                } else if !content_ids.is_empty() {
                    self.download_transcript_contents(session_id, content_ids);
                }
                self.redraw_requested = true;
            }
            ActionResult::Content {
                session_id,
                content_id,
                result,
            } => {
                if let Some(sess) = self.sessions.get_mut(&session_id) {
                    sess.pending_transcript_content.remove(&content_id);
                    match result {
                        Ok(text) => {
                            conversation_transcript::apply_hydrated_content(
                                sess,
                                &content_id,
                                &text,
                            );
                            sess.timeline.hydrate_content(&content_id, &text);
                            self.redraw_requested = true;
                        }
                        Err(error) => {
                            log::warn!(
                                "content fetch failed for {session_id}/{content_id}: {error}"
                            );
                        }
                    }
                }
            }
            ActionResult::SessionList(Ok(list)) => {
                self.session_list_refresh
                    .list_completed(true, Instant::now());
                // 新建会话的**兜底发现**：有在途 create 时把最新建的那个开出来。
                if !self.pending_creates.is_empty()
                    && let Some(entry) = list.iter().max_by_key(|e| e.created_at_ms)
                {
                    let session_id = entry.session_id.as_str().to_owned();
                    if !self.tabs.contains(&session_id) {
                        self.open_session_tab(&session_id);
                        self.pending_creates.clear();
                        self.transfer_pending_initial_prompt();
                        self.toast(NoticeLevel::Info, format!("新会话已创建 {session_id}"));
                    }
                }
                // 侧栏的活动点与已打开会话的活动状态都来自这里（V3 没有独立的
                // activity 端点，活动状态随摘要下发）。
                for entry in &list {
                    let session_id = entry.session_id.as_str().to_owned();
                    self.activity_cache.insert(session_id.clone(), entry.activity);
                    if let Some(sess) = self.sessions.get_mut(&session_id) {
                        sess.activity = Some(entry.activity);
                        sess.title = entry.title.clone();
                        if sess.tool_mode.is_empty() {
                            sess.tool_mode = session::tool_mode_label(entry.tool_mode).to_string();
                        }
                    }
                }
                self.session_list_cache = self.stable_session_order(list);
                self.session_list_at = Some(Instant::now());
                let count = self.filtered_sessions(self.home_show_archived).len();
                if count > 0 && self.home_selected >= count {
                    self.home_selected = count - 1;
                }
            }
            ActionResult::SessionList(Err(error)) => {
                self.session_list_refresh
                    .list_completed(false, Instant::now());
                self.toast(NoticeLevel::Error, format!("session.list: {error}"));
            }
            ActionResult::ProviderCatalog(Ok(catalog)) => {
                if self.provider_catalog.revision != catalog.revision {
                    log::info!(
                        "provider catalog updated: revision {} -> {} ({} providers)",
                        self.provider_catalog.revision,
                        catalog.revision,
                        catalog.providers.len()
                    );
                }
                self.provider_catalog = catalog;
                self.provider_catalog_fetched = true;
                if let Some(Overlay::Settings(st)) = self.overlays.last_mut() {
                    st.catalog = self.provider_catalog.clone();
                }
            }
            ActionResult::ProviderCatalog(Err(error)) => {
                log::warn!("config.providers: {error}");
            }
            ev @ (ActionResult::PairInvite(..)
            | ActionResult::Devices(..)
            | ActionResult::DeviceRevoked { .. }
            | ActionResult::RemoteReconnect { .. }) => self.handle_remote_result(ev),
            ActionResult::Account(result) => self.handle_account_result(result),
            ActionResult::ConfigLoaded(Ok(dto)) => {
                self.config = Some(dto);
                // 设置页可能先于配置加载打开：凭据来源在这里才第一次知道，
                // 账号行摘要/模型候选要跟着补一次（否则账号档会显示成 BYOK）。
                self.after_config_loaded();
            }
            ActionResult::ConfigLoaded(Err(error)) => {
                self.toast(NoticeLevel::Error, format!("config.load: {error}"));
            }
            ActionResult::ConfigWrite { label, result } => match result {
                Ok(dto) => {
                    self.toast(NoticeLevel::Info, format!("{label} 已保存"));
                    self.settings_saving = false;
                    if label == "设置"
                        && let Some(dto) = dto
                    {
                        self.config = Some(dto);
                        for overlay in &mut self.overlays {
                            if let Overlay::Settings(st) = overlay {
                                st.draft = Default::default();
                            }
                        }
                        self.after_config_loaded();
                    }
                }
                Err(error) => {
                    if label == "设置" {
                        self.settings_saving = false;
                    }
                    self.toast(NoticeLevel::Error, format!("{label}: {error}"));
                }
            },
            ActionResult::Uploaded {
                session_id,
                path,
                result,
            } => match result {
                Ok(hash) => {
                    let Some(sess) = self.sessions.get_mut(&session_id) else {
                        // 上传途中目标会话被关闭（异步竞态）：上传成功也无处可挂，
                        // 必须说出来而不是静默丢弃。
                        self.toast(
                            NoticeLevel::Error,
                            format!("附件已上传但目标会话已关闭：{session_id}"),
                        );
                        return;
                    };
                    sess.composer.attachments.push(session::Attachment {
                        content: ContentRef::Blob {
                            hash,
                            len: 0,
                        },
                    });
                    self.toast(NoticeLevel::Info, "附件已上传".to_string());
                }
                Err(error) => {
                    self.toast(NoticeLevel::Error, format!("附件上传失败 {path}: {error}"));
                }
            },
            ActionResult::Todos { session_id, result } => {
                self.todos_fetching.remove(&session_id);
                match result {
                    Ok(todos) => {
                        if let Some(sess) = self.sessions.get_mut(&session_id) {
                            sess.todos = Some(todos);
                        }
                    }
                    Err(error) => log::warn!("todo.status for {session_id}: {error}"),
                }
            }
            ActionResult::Team { session_id, result } => match result {
                Ok(overview) => {
                    self.teams
                        .entry(session_id.clone())
                        .or_default()
                        .replace_from_snapshot(overview.team);
                    self.reconcile_team_tracking(&session_id);
                    self.flush_pending_team_status();
                    self.redraw_requested = true;
                }
                Err(error) => {
                    log::warn!("team snapshot for {session_id} failed: {error}");
                }
            },
        }
    }
}
