//! DaemonEvents 消费单源：全局事件 → 侧栏/会话/设置/页面状态实时同步（零轮询）。
//!
//! 载荷全部是 `qaqh_protocol::DaemonEvent` 强类型；本模块只做幂等 upsert 与必要的权威重取
//! （工作区/配置/Providers/MCP），不存在任何定时拉取。

use gpui_kit::Context;
use qaqh_gpui_session::store::rows_from;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_gpui_wire::delivery::DeliveryState;
use qaqh_protocol::{CommandResponse, DaemonEvent, SessionId, SessionSummary, WorkspaceRequest};

use crate::daemon::{DaemonStore, PrimarySection};

/// 命令回执 → 投递状态（被拒判定沿用 V3 错误文案约定）。
pub(crate) fn delivered_state(result: &Result<CommandResponse, String>) -> DeliveryState {
    match result {
        Ok(response) => DeliveryState::from_response(response),
        Err(detail) if detail.contains("拒绝") || detail.contains("PermissionDenied") => {
            DeliveryState::Rejected
        }
        Err(_) => DeliveryState::Uncertain,
    }
}

impl DaemonStore {
    /// 消费一条守护进程全局事件。
    pub(crate) fn on_daemon_event(&mut self, event: DaemonEvent, cx: &mut Context<Self>) {
        match event {
            DaemonEvent::SessionUpserted { session } => {
                self.upsert_session_summary(*session, cx);
            }
            DaemonEvent::SessionRemoved { session_id } => {
                self.remove_session_summary(&session_id, cx);
            }
            DaemonEvent::SessionActivityChanged {
                session_id,
                activity,
            } => {
                let mut changed = false;
                if let Some(summary) = self
                    .summaries
                    .iter_mut()
                    .find(|summary| summary.session_id == session_id)
                    && summary.activity != activity
                {
                    summary.activity = activity;
                    changed = true;
                }
                if let Some(row) = self.sessions.iter_mut().find(|row| row.id == session_id)
                    && row.activity != activity
                {
                    row.activity = activity;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }
            DaemonEvent::WorkspacesChanged => {
                let _ = self
                    .requests
                    .unbounded_send(BridgeRequest::Workspace(WorkspaceRequest::List));
            }
            DaemonEvent::ConfigChanged => self.refresh_config(),
            DaemonEvent::ProvidersChanged => self.refresh_providers(),
            DaemonEvent::McpStatusChanged => {
                if self.section == PrimarySection::Tools
                    && matches!(self.tools_tab, crate::pages::ToolsTab::Mcp)
                {
                    self.mcp.refresh(&self.requests);
                }
            }
        }
    }

    /// 会话摘要 upsert：名册行、摘要表与已打开会话 store 三处同时对齐（幂等）。
    pub(crate) fn upsert_session_summary(
        &mut self,
        summary: SessionSummary,
        cx: &mut Context<Self>,
    ) {
        let session_id = summary.session_id.clone();
        let mut roster_changed = false;
        match self
            .summaries
            .iter_mut()
            .find(|slot| slot.session_id == session_id)
        {
            Some(slot) => {
                if *slot != summary {
                    *slot = summary.clone();
                    roster_changed = true;
                }
            }
            None => {
                self.summaries.push(summary.clone());
                roster_changed = true;
            }
        }
        if let Some(row) = rows_from(std::slice::from_ref(&summary)).into_iter().next() {
            match self.sessions.iter_mut().find(|slot| slot.id == session_id) {
                Some(slot) => {
                    *slot = row;
                    roster_changed = true;
                }
                None => {
                    self.sessions.push(row);
                    roster_changed = true;
                }
            }
        }
        for store in &self.stores {
            if store.read(cx).session_id == session_id {
                let next = summary.clone();
                store.update(cx, |store, cx| {
                    let changed = store.settings.as_ref() != Some(&next) || store.settings_pending;
                    if changed {
                        store.settings = Some(next);
                        store.settings_pending = false;
                        cx.notify();
                    }
                });
            }
        }
        if roster_changed {
            cx.notify();
        }
    }

    /// 会话已删除：名册与摘要同步摘除；正被选中则退回欢迎态。
    pub(crate) fn remove_session_summary(
        &mut self,
        session_id: &SessionId,
        cx: &mut Context<Self>,
    ) {
        let before = self.summaries.len() + self.sessions.len();
        self.summaries
            .retain(|summary| &summary.session_id != session_id);
        self.sessions.retain(|row| &row.id != session_id);
        let removed_current = self
            .current
            .as_ref()
            .is_some_and(|store| &store.read(cx).session_id == session_id);
        if removed_current {
            self.current = None;
        }
        if before != self.summaries.len() + self.sessions.len() || removed_current {
            cx.notify();
        }
    }

    /// 侧栏乐观改名：同帧上屏；RPC 失败时由错误分支重取权威名册回滚。
    pub(crate) fn optimistic_session_title(
        &mut self,
        session_id: &SessionId,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if let Some(summary) = self
            .summaries
            .iter_mut()
            .find(|summary| &summary.session_id == session_id)
        {
            summary.title = Some(title.to_string());
            changed = true;
        }
        if let Some(row) = self.sessions.iter_mut().find(|row| &row.id == session_id) {
            row.title = title.to_string();
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// 侧栏乐观归档/取消归档。
    pub(crate) fn optimistic_session_archived(
        &mut self,
        session_id: &SessionId,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if let Some(summary) = self
            .summaries
            .iter_mut()
            .find(|summary| &summary.session_id == session_id)
            && summary.archived != archived
        {
            summary.archived = archived;
            changed = true;
        }
        if let Some(row) = self.sessions.iter_mut().find(|row| &row.id == session_id)
            && row.archived != archived
        {
            row.archived = archived;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures::channel::mpsc::UnboundedReceiver;
    use gpui_kit::{AppContext as _, Entity, Window, WindowOptions};
    use qaqh_config::profile::{ConfigDto, ConfigPatch, SandboxPatch};
    use qaqh_gpui_session::persist::{Draft, Workbench};
    use qaqh_gpui_session::store::{SessionStore, rows_from};
    use qaqh_gpui_wire::bridge::BridgeMsg;
    use qaqh_protocol::{
        ActivityState, ConfigRequest, ConfigResponse, DaemonEvent, InputId, MemberBackend,
        McpRequest, SessionId, SessionResponse, SessionSummary, ToolMode, WorkspaceRequest,
    };

    use crate::daemon::{DaemonStore, PrimarySection};

    fn summary(id: &SessionId, title: &str, revision: u64) -> SessionSummary {
        SessionSummary {
            session_id: id.clone(),
            title: Some(title.to_owned()),
            workspace_id: None,
            cwd: None,
            archived: false,
            model_selection: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            settings_revision: revision,
            handoff_from: None,
            backend: MemberBackend::NativeSession,
            activity: ActivityState::Idle,
            created_at_ms: 1,
            updated_at_ms: 2,
        }
    }

    fn run_headless(
        run: impl FnOnce(
                &mut DaemonStore,
                &mut Window,
                &mut gpui_kit::Context<DaemonStore>,
                &mut UnboundedReceiver<BridgeRequest>,
            ) + 'static,
    ) {
        let passed = Arc::new(AtomicBool::new(false));
        let flag = passed.clone();
        gpui_kit::platform::headless().run(move |cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);

            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                cx.new(|cx| DaemonStore::new(tx, Workbench::default(), None, window, cx))
            });
            let flag = flag.clone();
            cx.spawn(async move |cx| {
                let window = open_task.await.expect("headless open_window");
                cx.update_window(window.into(), |root_view, window, cx| {
                    let daemon = root_view.downcast::<DaemonStore>().expect("root DaemonStore");
                    daemon.update(cx, |daemon, cx| {
                        run(daemon, window, cx, &mut rx);
                    });
                    flag.store(true, Ordering::SeqCst);
                })
                .expect("update_window");
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        assert!(passed.load(Ordering::SeqCst), "headless daemon scenario must run");
    }

    fn attach_store(
        daemon: &mut DaemonStore,
        cx: &mut gpui_kit::Context<DaemonStore>,
        window: &mut Window,
        session_id: &SessionId,
        initial: Option<SessionSummary>,
    ) -> Entity<SessionStore> {
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let store = cx.new(|cx| {
            SessionStore::new(
                session_id.clone(),
                tx,
                Draft::default(),
                daemon.blobs.clone(),
                window,
                cx,
            )
        });
        if let Some(initial) = initial {
            store.update(cx, |store, _| store.settings = Some(initial));
        }
        daemon.stores.push(store.clone());
        store
    }

    fn drain(rx: &mut UnboundedReceiver<BridgeRequest>) -> Vec<BridgeRequest> {
        let mut drained = Vec::new();
        while let Ok(request) = rx.try_recv() {
            drained.push(request);
        }
        drained
    }

    /// 宪法 #12 红→绿：PatchSettings 回执 Summary 必须以权威摘要解锁 settings_pending
    /// 并同步侧栏行，连续两次也绝不死锁；全程零额外轮询请求。
    #[test]
    fn summary_response_unlocks_pending_settings_and_updates_sidebar() {
        run_headless(|daemon, window, cx, rx| {
            let id = SessionId::new("SES-PATCH-RESPONSE").expect("sid");
            let old = summary(&id, "旧标题", 1);
            daemon.summaries = vec![old.clone()];
            daemon.sessions = rows_from(&[old.clone()]);
            let store = attach_store(daemon, cx, window, &id, Some(old.clone()));
            store.update(cx, |store, cx| {
                store.settings_pending = true;
                cx.notify();
            });
            daemon.current = Some(store.clone());

            let first = summary(&id, "第一次改设置", 2);
            daemon.handle(
                BridgeMsg::Session(Ok(SessionResponse::Summary(first.clone()))),
                window,
                cx,
            );
            assert_eq!(daemon.summaries[0], first);
            assert_eq!(daemon.sessions[0].title, "第一次改设置");
            assert_eq!(store.read(cx).settings.as_ref(), Some(&first));
            assert!(
                !store.read(cx).settings_pending,
                "权威 Summary 到达必须解除 settings_pending 死锁"
            );
            assert!(daemon.last_operation.is_none());

            // 幂等重放同一摘要 + 连续第二次 Summary 同样生效。
            daemon.handle(
                BridgeMsg::Session(Ok(SessionResponse::Summary(first.clone()))),
                window,
                cx,
            );
            let second = summary(&id, "第二次改设置", 3);
            daemon.handle(
                BridgeMsg::Session(Ok(SessionResponse::Summary(second.clone()))),
                window,
                cx,
            );
            assert_eq!(daemon.summaries[0], second);
            assert_eq!(daemon.sessions[0].title, "第二次改设置");
            assert_eq!(store.read(cx).settings.as_ref(), Some(&second));
            assert!(!store.read(cx).settings_pending);
            assert!(
                drain(rx).is_empty(),
                "Summary 回执与摘要 upsert 不得触发任何额外 RPC 轮询"
            );
        });
    }

    /// 宪法 #12 红→绿：DaemonEvents 驱动名册/活动态幂等同步；管理面事件才触发权威重取，
    /// 且 MCP 刷新被严格抑制在「工具→MCP」页签。
    #[test]
    fn daemon_events_sync_roster_and_gate_management_refreshes() {
        run_headless(|daemon, window, cx, rx| {
            let id = SessionId::new("SES-DAEMON-SYNC").expect("sid");
            let old = summary(&id, "初始标题", 1);
            daemon.summaries = vec![old.clone()];
            daemon.sessions = rows_from(&[old.clone()]);
            let store = attach_store(daemon, cx, window, &id, Some(old.clone()));
            store.update(cx, |store, _| store.settings_pending = true);

            let updated = summary(&id, "事件推送标题", 2);
            daemon.handle(
                BridgeMsg::Daemon(DaemonEvent::SessionUpserted {
                    session: Box::new(updated.clone()),
                }),
                window,
                cx,
            );
            assert_eq!(daemon.summaries[0], updated);
            assert_eq!(daemon.sessions[0].title, "事件推送标题");
            assert_eq!(store.read(cx).settings.as_ref(), Some(&updated));
            assert!(!store.read(cx).settings_pending);
            assert!(drain(rx).is_empty(), "SessionUpserted 不得触发任何 RPC");

            // 幂等重放。
            daemon.handle(
                BridgeMsg::Daemon(DaemonEvent::SessionUpserted {
                    session: Box::new(updated.clone()),
                }),
                window,
                cx,
            );
            assert_eq!(daemon.summaries, vec![updated.clone()]);
            assert!(drain(rx).is_empty());

            // 活动态更新摘要表与名册行。
            daemon.handle(
                BridgeMsg::Daemon(DaemonEvent::SessionActivityChanged {
                    session_id: id.clone(),
                    activity: ActivityState::Running,
                }),
                window,
                cx,
            );
            assert_eq!(daemon.summaries[0].activity, ActivityState::Running);
            assert_eq!(daemon.sessions[0].activity, ActivityState::Running);
            assert!(drain(rx).is_empty());

            // 管理面事件各自触发唯一的权威重取。
            daemon.handle(BridgeMsg::Daemon(DaemonEvent::WorkspacesChanged), window, cx);
            let requests = drain(rx);
            assert!(
                matches!(requests.as_slice(), [BridgeRequest::Workspace(WorkspaceRequest::List)]),
                "WorkspacesChanged 仅应重取工作区：{} 条", requests.len()
            );

            daemon.handle(BridgeMsg::Daemon(DaemonEvent::ConfigChanged), window, cx);
            let requests = drain(rx);
            assert!(
                matches!(requests.as_slice(), [BridgeRequest::Config(ConfigRequest::LoadFull)]),
                "ConfigChanged 仅应重取全量配置：{} 条", requests.len()
            );

            daemon.handle(BridgeMsg::Daemon(DaemonEvent::ProvidersChanged), window, cx);
            let requests = drain(rx);
            assert!(
                matches!(
                    requests.as_slice(),
                    [
                        BridgeRequest::Config(ConfigRequest::ListProviders),
                        BridgeRequest::Config(ConfigRequest::ListAcpAgents),
                    ]
                ),
                "ProvidersChanged 仅应重取服务商目录与 ACP 代理：{} 条", requests.len()
            );

            // 非「工具→MCP」页签时抑制 MCP 重取。
            daemon.section = PrimarySection::Home;
            daemon.handle(BridgeMsg::Daemon(DaemonEvent::McpStatusChanged), window, cx);
            assert!(drain(rx).is_empty(), "非 MCP 页签不得刷新 MCP");

            daemon.section = PrimarySection::Tools;
            daemon.tools_tab = crate::pages::ToolsTab::Mcp;
            daemon.handle(BridgeMsg::Daemon(DaemonEvent::McpStatusChanged), window, cx);
            let requests = drain(rx);
            assert!(
                matches!(requests.as_slice(), [BridgeRequest::Mcp(McpRequest::ListStatus)]),
                "MCP 页签下 McpStatusChanged 应刷新状态：{} 条", requests.len()
            );
        });
    }

    /// 宪法 #12 红→绿：SessionRemoved 摘除侧栏行；当前会话被删则退回欢迎态。
    #[test]
    fn session_removed_drops_roster_row_and_clears_current() {
        run_headless(|daemon, window, cx, rx| {
            let id = SessionId::new("SES-REMOVED").expect("sid");
            let old = summary(&id, "将被删除", 1);
            daemon.summaries = vec![old.clone()];
            daemon.sessions = rows_from(&[old.clone()]);
            let store = attach_store(daemon, cx, window, &id, Some(old));
            daemon.current = Some(store);

            daemon.handle(
                BridgeMsg::Daemon(DaemonEvent::SessionRemoved {
                    session_id: id.clone(),
                }),
                window,
                cx,
            );
            assert!(daemon.summaries.is_empty());
            assert!(daemon.sessions.is_empty());
            assert!(daemon.current.is_none(), "当前会话被删除必须退回欢迎态");
            assert!(drain(rx).is_empty());
        });
    }

    /// 宪法 #12 红→绿：命令被拒必须把原消息（文本/图片/附件）原样恢复为草稿并清空 outbox。
    #[test]
    fn rejected_command_restores_pending_message_to_composer() {
        run_headless(|daemon, window, cx, _rx| {
            let id = SessionId::new("SES-REJECT-RESTORE").expect("sid");
            let store = attach_store(daemon, cx, window, &id, None);
            store.update(cx, |store, _| {
                store.pending_send = Some(qaqh_gpui_session::store::PendingSend {
                    input_id: InputId::new("inp-reject").expect("input id"),
                    text: "被拒消息".into(),
                    attachments: vec![qaqh_protocol::ContentRef::Inline {
                        text: "附件正文".into(),
                    }],
                    images: Vec::new(),
                });
                store.outbox = Some(qaqh_gpui_wire::delivery::Outbox::new("cmd-reject"));
            });
            daemon.current = Some(store.clone());

            daemon.handle(
                BridgeMsg::Command {
                    session_id: Some(id),
                    command_id: "cmd-reject".into(),
                    result: Err("PermissionDenied: 请求被拒绝".into()),
                },
                window,
                cx,
            );
            let store = store.read(cx);
            assert!(store.outbox.is_none(), "被拒后 outbox 必须清空");
            assert!(store.pending_send.is_none(), "被拒后 pending_send 必须归还草稿");
            assert_eq!(
                store.composer.read(cx).value(),
                "被拒消息",
                "被拒消息必须同帧恢复回输入框"
            );
            assert_eq!(store.attachments.len(), 1, "被拒消息附件必须一并恢复");
        });
    }

    /// 宪法 #12 红→绿：设置开关写口同帧乐观投影，失败一次即重取权威配置回滚，
    /// 且不会因 LoadFull 自身失败形成重取环；权威 FullDocument 到达覆盖本地投影。
    #[test]
    fn config_write_is_optimistic_and_rolls_back_on_error() {
        run_headless(|daemon, window, cx, rx| {
            daemon.config = Some(ConfigDto::default());
            assert!(!daemon.config.as_ref().expect("config").sandbox.enabled);

            let outcome = crate::settings_ui::save(
                daemon,
                ConfigPatch {
                    sandbox: Some(SandboxPatch { enabled: Some(true) }),
                    ..Default::default()
                },
            );
            assert!(outcome.is_ok());
            assert!(
                daemon.config.as_ref().expect("config").sandbox.enabled,
                "开关补丁必须同帧投影到 config"
            );
            assert!(daemon.config_optimistic);
            let requests = drain(rx);
            assert!(
                matches!(
                    requests.as_slice(),
                    [BridgeRequest::Config(ConfigRequest::PatchFull { .. })]
                ),
                "乐观投影后仍必须发出唯一 PatchFull：{} 条", requests.len()
            );

            // 写失败：必须重取权威配置回滚一次。
            daemon.handle(
                BridgeMsg::Config(Err("配置写失败".into())),
                window,
                cx,
            );
            assert!(!daemon.config_optimistic);
            assert!(
                daemon
                    .last_operation
                    .as_deref()
                    .is_some_and(|line| line.contains("配置操作失败")),
                "失败必须上屏错误：{:?}",
                daemon.last_operation
            );
            let requests = drain(rx);
            assert!(
                matches!(
                    requests.as_slice(),
                    [BridgeRequest::Config(ConfigRequest::LoadFull)]
                ),
                "写失败必须触发一次权威 LoadFull 回滚：{} 条", requests.len()
            );

            // LoadFull 自身失败不得再触发第二次重取（防重取环）。
            daemon.handle(
                BridgeMsg::Config(Err("LoadFull 也失败".into())),
                window,
                cx,
            );
            assert!(
                drain(rx).is_empty(),
                "无乐观投影时的失败不得再发 LoadFull（防止无限重取环）"
            );

            // 权威 FullDocument 覆盖本地乐观投影并清标记。
            let outcome = crate::settings_ui::save(
                daemon,
                ConfigPatch {
                    sandbox: Some(SandboxPatch { enabled: Some(false) }),
                    ..Default::default()
                },
            );
            assert!(outcome.is_ok());
            assert!(!daemon.config.as_ref().expect("config").sandbox.enabled);
            let _ = drain(rx);
            let authoritative = ConfigDto {
                sandbox: qaqh_config::profile::SandboxDto { enabled: true },
                permission_level: 3,
                ..ConfigDto::default()
            };
            let raw = qaqh_protocol::JsonText::new(
                serde_json::to_string(&authoritative).expect("serialize config"),
            );
            daemon.handle(
                BridgeMsg::Config(Ok(ConfigResponse::FullDocument { raw })),
                window,
                cx,
            );
            assert!(!daemon.config_optimistic);
            assert_eq!(
                daemon.config.as_ref(),
                Some(&authoritative),
                "权威 FullDocument 必须覆盖本地乐观投影"
            );
        });
    }
}
