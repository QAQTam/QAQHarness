//! 会话 store 缓存池、非活跃压缩、投影同步与切换/淘汰生命周期(从 `daemon.rs` 抽离)。

use std::time::{Duration, Instant};

use gpui_kit::{AppContext as _, Context, Entity, Window};
use qaqh_gpui_session::nav_projection::SessionProjection;
use qaqh_gpui_session::store::SessionStore;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::SessionId;

use crate::daemon::{DaemonStore, PrimarySection};

/// 缓存会话上限(活跃 1 + 最近切换 2):超出按 LRU 淘汰实体。
const MAX_CACHED_SESSIONS: usize = 3;
/// 离开前台超过该时长即压缩:释放终端网格并把时间线裁到最近 100 块。
const INACTIVE_COMPACT_AFTER: Duration = Duration::from_secs(60);

impl DaemonStore {
    /// 快照到达后同步当前会话的低频投影(避免切入新会话后侧栏状态停留在空初态)。
    pub(crate) fn sync_projection_for_store(
        &mut self,
        store: &Entity<SessionStore>,
        cx: &mut Context<Self>,
    ) {
        let is_current = self.current.as_ref().is_some_and(|current| current == store);
        if !is_current {
            return;
        }
        let next = SessionProjection::of(store.read(cx));
        if self.projection.absorb(&next) {
            cx.notify();
        }
    }

    /// 2s 周期记账:离开前台超过 `INACTIVE_COMPACT_AFTER` 的缓存会话执行压缩
    /// (释放终端网格 + 时间线裁到 100 块);仍在前台的会话不动。
    pub fn sweep_inactive_stores(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current.as_ref().map(|store| store.read(cx).session_id.clone())
        else {
            return;
        };
        let now = Instant::now();
        let idle: Vec<Entity<SessionStore>> = self
            .stores
            .iter()
            .filter(|store| store.read(cx).session_id != current)
            .filter(|store| {
                let id = store.read(cx).session_id.clone();
                self.store_focus_at
                    .get(&id)
                    .is_none_or(|at| now.duration_since(*at) >= INACTIVE_COMPACT_AFTER)
            })
            .cloned()
            .collect();
        for store in idle {
            store.update(cx, |store, _| store.compact_inactive());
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
        self.persist(cx);
        self.workbench.recent_session = Some(seed.as_str().to_owned());
        // 已访问过的会话直接复用 store(状态/流保持);新会话才 attach。
        let existing = self
            .stores
            .iter()
            .find(|store| store.read(cx).session_id == seed)
            .cloned();
        match existing {
            Some(store) => {
                // LRU:复用的会话移到末尾,避免被新会话挤出缓存。
                self.stores.retain(|cached| cached != &store);
                self.stores.push(store.clone());
                self.sync_store_lineage(&store, cx);
                let since_seq = store.read(cx).seq;
                store.update(cx, |store, _| {
                    store.snapshot_pending = true;
                    store.buffered_frames.clear();
                });
                self.store_focus_at.insert(seed.clone(), Instant::now());
                let _ = self
                    .requests
                    .unbounded_send(BridgeRequest::Select { session_id: seed, since_seq });
                self.projection = SessionProjection::of(store.read(cx));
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
                    SessionStore::new(seed.clone(), requests, draft, self.blobs.clone(), window, cx)
                });
                store.update(cx, |store, _| {
                    store.handoff_anchors = anchors;
                    store.catalog = self.providers.clone();
                    store.siwc_ready = siwc_ready;
                    store.dsaccount_signed_in = ds_ready;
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
                    |daemon, source, event: &qaqh_gpui_session::store::SessionNavEvent, window, cx| {
                        match event {
                            qaqh_gpui_session::store::SessionNavEvent::Projection { projection } => {
                                let is_current = daemon
                                    .current
                                    .as_ref()
                                    .is_some_and(|current| current == source);
                                if is_current && daemon.projection.absorb(projection) {
                                    cx.notify();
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
                                ..
                            } => {
                                daemon.sync_sidebar_for_side_panel(cx);
                            }
                            qaqh_gpui_session::store::SessionNavEvent::OpenAccess => {
                                daemon.navigate(PrimarySection::Access, window, cx);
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
                self.store_focus_at.insert(seed.clone(), Instant::now());
                self.projection = SessionProjection::of(store.read(cx));
                self.current = Some(store);
                if self.stores.len() > MAX_CACHED_SESSIONS {
                    let evicted = self.stores.remove(0);
                    let evicted_id = evicted.read(cx).session_id.clone();
                    self.session_subs.retain(|(sid, _)| sid != &evicted_id);
                    self.store_focus_at.remove(&evicted_id);
                }
                let _ = self
                    .requests
                    .unbounded_send(BridgeRequest::Select { session_id: seed, since_seq: 0 });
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
        self.store_focus_at.remove(&session_id);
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
