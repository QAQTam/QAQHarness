//! 会话 store 单活槽位、投影同步与切换/淘汰生命周期(从 `daemon.rs` 抽离)。

use gpui_kit::{App, AppContext as _, Context, Entity, Window};
use qaqh_gpui_session::nav_projection::SessionProjection;
use qaqh_gpui_session::store::{PendingFirstMessage, SessionStore, StreamState};
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::SessionId;

use crate::daemon::{DaemonStore, PrimarySection};

/// 仅保留当前可视会话(切走即淘汰旧实体并释放其全部文本与面板状态)。
const MAX_CACHED_SESSIONS: usize = 1;

/// 新建会话/手动分叉的首条消息只在「权威快照已落定且事件流已开启」时才消费并投递；
/// 若任一条件尚未就绪则原地保留，待另一条消息到达时再触发，避免时序反转静默丢单。
pub(crate) fn flush_pending_first_message(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    if store.snapshot_pending || !matches!(store.stream, StreamState::Open) {
        return;
    }
    let Some(first) = store.pending_first_message.take() else {
        return;
    };
    match first {
        PendingFirstMessage::UserPrompt(text) => {
            store.composer.update(cx, |composer, cx| {
                composer.set_value(text.as_str(), window, cx)
            });
            if let Some(reason) = store.composer_send(window, cx) {
                store.operation_error = Some(reason.into());
            }
        }
        PendingFirstMessage::HandoffDoc {
            from_session_id,
            doc,
        } => {
            if let Some(reason) = store.send_handoff_doc(&from_session_id, doc, cx) {
                store.operation_error = Some(reason.into());
            }
        }
    }
}

impl DaemonStore {
    /// 快照到达后同步当前会话的低频投影(避免切入新会话后侧栏状态停留在空初态)。
    pub(crate) fn sync_projection_for_store(
        &mut self,
        store: &Entity<SessionStore>,
        cx: &mut Context<Self>,
    ) {
        let is_current = self
            .current
            .as_ref()
            .is_some_and(|current| current == store);
        if !is_current {
            return;
        }
        let next = SessionProjection::of(store.read(cx));
        if let Some(sid) = next.session_id.as_ref() {
            self.sync_failed_session(sid, next.turn_tone);
        }
        if self.projection.absorb(&next) {
            cx.notify();
        }
    }

    /// 淘汰超出单活上限的旧会话实体(保留末尾当前会话)，并兜底未投递的首条输入文本。
    fn evict_excess_stores(&mut self, cx: &App) {
        while self.stores.len() > MAX_CACHED_SESSIONS {
            let evicted = self.stores.remove(0);
            let (evicted_id, pending_prompt) = {
                let store = evicted.read(cx);
                let pending_prompt = match &store.pending_first_message {
                    Some(PendingFirstMessage::UserPrompt(text)) => Some(text.clone()),
                    _ => None,
                };
                (store.session_id.clone(), pending_prompt)
            };
            if let Some(prompt) = pending_prompt {
                let draft = self
                    .workbench
                    .drafts
                    .entry(evicted_id.as_str().to_owned())
                    .or_default();
                if draft.text.is_empty() {
                    draft.text = prompt;
                }
            }
            self.session_subs.retain(|(sid, _)| sid != &evicted_id);
        }
    }

    pub fn select(&mut self, seed: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.fly_box = None;
        self.fly_box_epoch = self.fly_box_epoch.wrapping_add(1);
        if self.section != PrimarySection::Home || self.new_session_open {
            self.page_epoch = self.page_epoch.wrapping_add(1);
        }
        self.section = PrimarySection::Home;
        self.new_session_open = false;
        self.workbench.recent_session = Some(seed.as_str().to_owned());
        self.persist(cx);
        // 重复选中当前会话时直接复用 store；切换到其他会话时立即淘汰旧实体。
        let existing = self
            .stores
            .iter()
            .find(|store| store.read(cx).session_id == seed)
            .cloned();
        match existing {
            Some(store) => {
                // 移到末尾后再按上限淘汰，确保 `stores` 内仅剩当前会话。
                self.stores.retain(|cached| cached != &store);
                self.stores.push(store.clone());
                self.evict_excess_stores(cx);
                self.sync_store_lineage(&store, cx);
                let since_seq = store.read(cx).seq;
                store.update(cx, |store, _| {
                    store.snapshot_pending = true;
                    store.stream = StreamState::Connecting;
                    store.buffered_frames.clear();
                });
                let _ = self.requests.unbounded_send(BridgeRequest::Select {
                    session_id: seed,
                    since_seq,
                });
                self.projection = SessionProjection::of(store.read(cx));
                if let Some(sid) = self.projection.session_id.as_ref() {
                    let sid = sid.clone();
                    let tone = self.projection.turn_tone;
                    self.sync_failed_session(&sid, tone);
                }
                self.current = Some(store);
                self.sync_sidebar_for_side_panel(cx);
                cx.notify();
            }
            None => {
                let requests = self.requests.clone();
                let anchors = self.handoff_anchors.clone();
                let draft = self
                    .workbench
                    .drafts
                    .get(seed.as_str())
                    .cloned()
                    .unwrap_or_default();
                let siwc_ready = self.siwc_ready();
                let ds_ready = self.dsaccount_signed_in();
                let store = cx.new(|cx| {
                    SessionStore::new(
                        seed.clone(),
                        requests,
                        draft,
                        self.blobs.clone(),
                        window,
                        cx,
                    )
                });
                store.update(cx, |store, _| {
                    store.handoff_anchors = anchors;
                    store.catalog = self.providers.clone();
                    store.siwc_ready = siwc_ready;
                    store.dsaccount_signed_in = ds_ready;
                    store.overview.ratio = self.workbench.overview_ratio;
                    store.settings = self
                        .summaries
                        .iter()
                        .find(|summary| summary.session_id == seed)
                        .cloned();
                });
                if let Some(cwd) = self
                    .sessions
                    .iter()
                    .find(|row| row.id == seed)
                    .and_then(|row| row.cwd.as_deref())
                {
                    store.update(cx, |store, _| store.code_panel.cwd = Some(cwd.into()));
                }
                self.sync_store_lineage(&store, cx);
                let sub = cx.subscribe_in(
                    &store,
                    window,
                    |daemon,
                     source,
                     event: &qaqh_gpui_session::store::SessionNavEvent,
                     window,
                     cx| {
                        match event {
                            qaqh_gpui_session::store::SessionNavEvent::Projection {
                                projection,
                            } => {
                                let is_current = daemon
                                    .current
                                    .as_ref()
                                    .is_some_and(|current| current == source);
                                if is_current {
                                    if let Some(sid) = projection.session_id.as_ref() {
                                        daemon.sync_failed_session(sid, projection.turn_tone);
                                    }
                                    if daemon.projection.absorb(projection) {
                                        cx.notify();
                                    }
                                }
                            }
                            qaqh_gpui_session::store::SessionNavEvent::OpenSession {
                                session_id,
                                fly_from_session,
                            } => {
                                daemon.jump_with_fly(
                                    session_id.clone(),
                                    fly_from_session.clone(),
                                    window,
                                    cx,
                                );
                            }
                            qaqh_gpui_session::store::SessionNavEvent::SidePanelOpenChanged {
                                open,
                            } => {
                                if *open {
                                    daemon.inspector_open = false;
                                }
                                daemon.sync_sidebar_for_side_panel(cx);
                            }
                            qaqh_gpui_session::store::SessionNavEvent::OverviewRatioChanged {
                                ratio,
                            } => {
                                daemon.workbench.overview_ratio = *ratio;
                                daemon.persist(cx);
                            }
                            qaqh_gpui_session::store::SessionNavEvent::OpenAccess => {
                                daemon.navigate(PrimarySection::Access, window, cx);
                            }
                            qaqh_gpui_session::store::SessionNavEvent::OpenGitHubWorkbench => {
                                daemon.navigate(PrimarySection::GitHub, window, cx);
                            }
                            qaqh_gpui_session::store::SessionNavEvent::StartSessionWithPrompt {
                                from_session_id,
                                title,
                                prompt,
                            } => {
                                crate::github_workbench::start_session_with_prompt(
                                    daemon,
                                    from_session_id.clone(),
                                    title.clone(),
                                    prompt.clone(),
                                );
                            }
                            qaqh_gpui_session::store::SessionNavEvent::HandoffFork {
                                from_session_id,
                                title,
                                doc,
                            } => {
                                daemon.fork_handoff(
                                    from_session_id.clone(),
                                    title.clone(),
                                    doc.clone(),
                                );
                            }
                            qaqh_gpui_session::store::SessionNavEvent::SessionRemoved {
                                session_id,
                            } => {
                                daemon.close_session(session_id.clone(), window, cx);
                            }
                        }
                    },
                );
                self.session_subs.push((seed.clone(), sub));
                self.stores.push(store.clone());
                self.projection = SessionProjection::of(store.read(cx));
                if let Some(sid) = self.projection.session_id.as_ref() {
                    let sid = sid.clone();
                    let tone = self.projection.turn_tone;
                    self.sync_failed_session(&sid, tone);
                }
                self.current = Some(store);
                self.evict_excess_stores(cx);
                let _ = self.requests.unbounded_send(BridgeRequest::Select {
                    session_id: seed,
                    since_seq: 0,
                });
                self.sync_sidebar_for_side_panel(cx);
                cx.notify();
            }
        }
    }

    /// 会话被服务端删除:淘汰缓存并切到下一个可用会话;若已无会话则归零投影。
    pub(crate) fn close_session(
        &mut self,
        session_id: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_current = self
            .current
            .as_ref()
            .is_some_and(|store| store.read(cx).session_id == session_id);
        self.stores
            .retain(|store| store.read(cx).session_id != session_id);
        self.session_subs.retain(|(id, _)| id != &session_id);
        self.failed_sessions.remove(&session_id);
        if was_current {
            self.current = None;
            let next = self
                .sessions
                .iter()
                .find(|row| row.id != session_id && !row.archived)
                .map(|row| row.id.clone());
            if let Some(next) = next {
                self.select(next, window, cx);
            } else {
                self.projection = SessionProjection::default();
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, WindowOptions};
    use qaqh_gpui_session::persist::Workbench;
    use qaqh_gpui_session::store::{PendingFirstMessage, StreamState};
    use qaqh_gpui_wire::bridge::{BridgeMsg, BridgeRequest, StreamProgress};
    use qaqh_protocol::{
        ActivityState, CommandRequest, SessionId, SessionResponse, SessionSnapshot, SessionSummary,
        ToolMode,
    };

    use crate::daemon::DaemonStore;

    fn empty_summary(session_id: &SessionId, handoff_from: Option<SessionId>) -> SessionSummary {
        SessionSummary {
            session_id: session_id.clone(),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            model_selection: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from,
            backend: qaqh_protocol::MemberBackend::NativeSession,
            activity: ActivityState::Idle,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    fn empty_snapshot(session_id: &SessionId, handoff_from: Option<SessionId>) -> SessionSnapshot {
        SessionSnapshot {
            session_id: session_id.clone(),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            settings_revision: 0,
            model_selection: None,
            activity: ActivityState::Idle,
            timeline_epoch: 0,
            seq: 0,
            turns: Vec::new(),
            tail_blocks: Vec::new(),
            tool_calls: Vec::new(),
            pending_interactions: Vec::new(),
            exec_sessions: Vec::new(),
            subagents: Vec::new(),
            goal: None,
            pinned_compaction: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            handoff_from,
            created_at_ms: 1,
            surfaces: Vec::new(),
            backend: qaqh_protocol::MemberBackend::NativeSession,
            acp_options: None,
        }
    }

    /// 宪法 #12 反证:复现 `8628d642` 时序反转——`BridgeMsg::Snapshot` 先于 `BridgeMsg::Stream(Open)` 到达时，
    /// 新建会话首条消息（`UserPrompt`）与手动交接分叉（`HandoffDoc`）均不得在 `Connecting` 期被提前消费丢弃，
    /// 必须在快照与事件流双就绪后立即一次性投递（无需连按两次发送）。
    #[test]
    fn pending_first_message_flushes_in_both_snapshot_and_stream_orders() {
        let passed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let passed_flag = passed.clone();

        gpui_kit::platform::headless().run(move |cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);

            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| DaemonStore::new(tx, Workbench::default(), None, window, cx))
            });

            cx.spawn(async move |cx| {
                let window = open_task.await.expect("headless open_window");
                cx.update_window(window.into(), |root_view, window, cx| {
                    let daemon = root_view
                        .downcast::<DaemonStore>()
                        .expect("root is DaemonStore");

                    // 场景 A: 欢迎页首条消息，且 Snapshot 先于 Stream(Open) 到达（8628d642 故障序）
                    daemon.update(cx, |daemon, cx| {
                        daemon
                            .startup_input
                            .update(cx, |field, cx| field.set_value("nihao", window, cx));
                        daemon.submit_startup(cx);

                        let sid1 = SessionId::new("ses_first_msg_1").expect("sid1");
                        daemon.handle(
                            BridgeMsg::Session(Ok(SessionResponse::Created(empty_summary(
                                &sid1, None,
                            )))),
                            window,
                            cx,
                        );
                        let store = daemon.current.clone().expect("store created");
                        assert!(matches!(
                            store.read(cx).pending_first_message,
                            Some(PendingFirstMessage::UserPrompt(ref text)) if text == "nihao"
                        ));

                        // 1) Snapshot 先到，此时 stream 仍是 Connecting：严禁提前消费或拒发丢弃！
                        daemon.handle(
                            BridgeMsg::Snapshot(Box::new(empty_snapshot(&sid1, None))),
                            window,
                            cx,
                        );
                        assert!(
                            matches!(
                                store.read(cx).pending_first_message,
                                Some(PendingFirstMessage::UserPrompt(_))
                            ),
                            "Snapshot 先到达且流未 Open 时必须保留 pending_first_message"
                        );
                        assert!(store.read(cx).outbox.is_none());

                        // 2) Stream(Open) 后到：必须立即自动投递 "nihao"，无需再按第二次发送！
                        daemon.handle(
                            BridgeMsg::Stream(
                                sid1,
                                StreamProgress {
                                    ended: false,
                                    ..StreamProgress::default()
                                },
                            ),
                            window,
                            cx,
                        );
                        let store_read = store.read(cx);
                        assert!(store_read.pending_first_message.is_none());
                        assert!(matches!(store_read.stream, StreamState::Open));
                        assert!(
                            store_read.outbox.is_some(),
                            "Stream Open 后必须立即入队发送"
                        );
                        assert_eq!(
                            store_read.pending_send.as_ref().map(|p| p.text.as_str()),
                            Some("nihao")
                        );
                    });

                    let mut sent_user_prompt = false;
                    while let Ok(req) = rx.try_recv() {
                        if let BridgeRequest::Command {
                            request: CommandRequest::SendPrompt { text, .. },
                            ..
                        } = req
                            && text == "nihao"
                        {
                            sent_user_prompt = true;
                        }
                    }
                    assert!(sent_user_prompt, "必须实际向桥发出 SendInput(\"nihao\")");

                    // 场景 B: 手动交接分叉 (HandoffDoc)，且 Stream(Open) 先于 Snapshot 到达
                    daemon.update(cx, |daemon, cx| {
                        let parent = SessionId::new("ses_parent_1").expect("parent");
                        let child = SessionId::new("ses_child_1").expect("child");
                        daemon.fork_handoff(
                            parent.clone(),
                            Some("child".into()),
                            "# handoff body".into(),
                        );
                        daemon.handle(
                            BridgeMsg::Session(Ok(SessionResponse::Created(empty_summary(
                                &child,
                                Some(parent),
                            )))),
                            window,
                            cx,
                        );
                        let store = daemon.current.clone().expect("child store");

                        // 1) Stream(Open) 先到，此时 snapshot_pending=true：必须保留 HandoffDoc
                        daemon.handle(
                            BridgeMsg::Stream(
                                child.clone(),
                                StreamProgress {
                                    ended: false,
                                    ..StreamProgress::default()
                                },
                            ),
                            window,
                            cx,
                        );
                        assert!(matches!(
                            store.read(cx).pending_first_message,
                            Some(PendingFirstMessage::HandoffDoc { .. })
                        ));

                        // 2) Snapshot 后到：必须立即发送 HandoffDoc 且不污染输入框
                        daemon.handle(
                            BridgeMsg::Snapshot(Box::new(empty_snapshot(&child, None))),
                            window,
                            cx,
                        );
                        let store_read = store.read(cx);
                        assert!(store_read.pending_first_message.is_none());
                        assert!(store_read.outbox.is_some());
                        assert!(store_read.composer.read(cx).value().is_empty());
                    });

                    let mut sent_handoff = false;
                    while let Ok(req) = rx.try_recv() {
                        if let BridgeRequest::Command {
                            request: CommandRequest::SendPrompt { text, input_id, .. },
                            ..
                        } = req
                            && text == "# handoff body"
                            && input_id.as_str() == "handoff-doc:ses_parent_1:manual"
                        {
                            sent_handoff = true;
                        }
                    }
                    assert!(sent_handoff, "必须发出权威 handoff-doc 指纹首条消息");
                    passed_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                })
                .expect("update headless window");

                cx.update(|cx| cx.quit());
            })
            .detach();
        });

        assert!(
            passed.load(std::sync::atomic::Ordering::SeqCst),
            "headless 测试未完成执行"
        );
    }

    /// 宪法 #12 红→绿:多会话切换必须仅保留当前可视会话，立即淘汰旧实体与订阅，
    /// 同时保留旧会话草稿与未投递的首条用户输入。
    #[test]
    fn switching_sessions_evicts_previous_store_and_preserves_draft() {
        let passed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let passed_flag = passed.clone();

        gpui_kit::platform::headless().run(move |cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);

            let (tx, _rx) = futures::channel::mpsc::unbounded();
            let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| DaemonStore::new(tx, Workbench::default(), None, window, cx))
            });

            cx.spawn(async move |cx| {
                let window = open_task.await.expect("headless open_window");
                let (weak_a, weak_b, weak_c) = cx
                    .update_window(window.into(), |root_view, window, cx| {
                        let daemon = root_view
                            .downcast::<DaemonStore>()
                            .expect("root is DaemonStore");
                        let sid_a = SessionId::new("ses_evict_a").expect("sid_a");
                        let sid_b = SessionId::new("ses_evict_b").expect("sid_b");
                        let sid_c = SessionId::new("ses_evict_c").expect("sid_c");
                        let sid_d = SessionId::new("ses_evict_d").expect("sid_d");

                        daemon.update(cx, |daemon, cx| {
                            daemon.select(sid_a.clone(), window, cx);
                            let store_a = daemon.current.clone().expect("store_a");
                            let weak_a = store_a.downgrade();
                            store_a.update(cx, |store, cx| {
                                store
                                    .composer
                                    .update(cx, |field, cx| field.set_value("draft-a", window, cx));
                            });
                            drop(store_a);

                            daemon.select(sid_b.clone(), window, cx);
                            assert_eq!(daemon.stores.len(), 1, "切换后只应保留当前可视会话");
                            assert_eq!(daemon.stores[0].read(cx).session_id, sid_b);
                            assert_eq!(daemon.session_subs.len(), 1);
                            assert_eq!(daemon.session_subs[0].0, sid_b);
                            assert_eq!(
                                daemon
                                    .workbench
                                    .drafts
                                    .get(sid_a.as_str())
                                    .map(|d| d.text.as_str()),
                                Some("draft-a"),
                                "切走前必须保存旧会话草稿"
                            );

                            let store_b = daemon.current.clone().expect("store_b");
                            let weak_b = store_b.downgrade();
                            daemon.select(sid_b.clone(), window, cx);
                            assert_eq!(daemon.stores.len(), 1);
                            assert_eq!(
                                daemon.current.as_ref().map(|s| s.entity_id()),
                                Some(store_b.entity_id()),
                                "重复选中当前会话应直接复用实体"
                            );
                            drop(store_b);

                            // 切回 A:重建 store 并恢复草稿，同时淘汰 B。
                            daemon.select(sid_a.clone(), window, cx);
                            assert_eq!(daemon.stores.len(), 1);
                            assert_eq!(daemon.stores[0].read(cx).session_id, sid_a);
                            assert_eq!(
                                daemon
                                    .current
                                    .as_ref()
                                    .expect("store_a reloaded")
                                    .read(cx)
                                    .composer
                                    .read(cx)
                                    .value(),
                                "draft-a",
                                "切回 A 必须恢复已保存草稿"
                            );

                            // 未投递的启动页首条用户输入在切走时兜底进草稿，不静默丢失。
                            daemon.select(sid_c.clone(), window, cx);
                            let store_c = daemon.current.clone().expect("store_c");
                            let weak_c = store_c.downgrade();
                            store_c.update(cx, |store, _| {
                                store.pending_first_message =
                                    Some(PendingFirstMessage::UserPrompt("first-c".into()));
                            });
                            drop(store_c);

                            daemon.select(sid_d.clone(), window, cx);
                            assert_eq!(daemon.stores.len(), 1);
                            assert_eq!(daemon.stores[0].read(cx).session_id, sid_d);
                            assert_eq!(
                                daemon
                                    .workbench
                                    .drafts
                                    .get(sid_c.as_str())
                                    .map(|d| d.text.as_str()),
                                Some("first-c"),
                                "未投递的 UserPrompt 切走后应兜底保留在草稿"
                            );

                            (weak_a, weak_b, weak_c)
                        })
                    })
                    .expect("update headless window");

                cx.update(|cx| {
                    assert!(weak_a.upgrade().is_none(), "被淘汰的会话 A 实体必须被释放");
                    assert!(weak_b.upgrade().is_none(), "被淘汰的会话 B 实体必须被释放");
                    assert!(weak_c.upgrade().is_none(), "被淘汰的会话 C 实体必须被释放");
                    passed_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    cx.quit();
                });
            })
            .detach();
        });

        assert!(
            passed.load(std::sync::atomic::Ordering::SeqCst),
            "headless 测试未完成执行"
        );
    }
}
