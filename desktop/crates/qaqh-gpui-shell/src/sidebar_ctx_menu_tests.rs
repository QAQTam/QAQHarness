//! 侧栏右键删除：第一次点击只武装确认，不得被全屏遮罩在同一次点击里关掉。

use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, point, px};
use qaqh_gpui_session::persist::Workbench;
use qaqh_gpui_session::store::SessionRow;
use qaqh_gpui_wire::bridge::{BridgeRequest, ConnectionState};
use qaqh_protocol::{ActivityState, MemberBackend, SessionId, SessionRequest};

use crate::daemon::{DaemonStore, SidebarCtxMenu, SidebarCtxTarget};

fn ready() -> ConnectionState {
    ConnectionState::Ready {
        server_instance_id: "test".into(),
        build_id: "test".into(),
    }
}

fn dismiss_splash(daemon: &mut DaemonStore) {
    daemon.connection = ready();
    daemon.splash.on_connection(&daemon.connection);
    daemon.splash.mark_sessions_ready();
    daemon.splash.mark_workspaces_ready();
    daemon
        .splash
        .tick(Instant::now() + Duration::from_secs(3), &daemon.connection, false);
    assert!(daemon.splash.is_done(), "splash must unmount before clicking the menu");
}

fn delete_ids(rx: &mut UnboundedReceiver<BridgeRequest>) -> Vec<SessionId> {
    let mut ids = Vec::new();
    while let Ok(request) = rx.try_recv() {
        if let BridgeRequest::Session(SessionRequest::Delete { session_id }) = request {
            ids.push(session_id);
        }
    }
    ids
}

#[gpui_kit::test]
fn session_delete_confirm_survives_the_arming_click(cx: &mut TestAppContext) {
    cx.update(|cx| {
        qaqh_gpui_kit::settings::init(cx);
        gpui_kit::init(cx);
        qaqh_gpui_kit::theme::init(cx);
    });

    let (tx, mut rx) = unbounded();
    let window = cx.add_window(move |window, cx| {
        DaemonStore::new(tx, Workbench::default(), None, window, cx)
    });
    let session_id = SessionId::new("SES-CTX-DELETE").expect("sid");

    cx.update_window(window.into(), |root, window, cx| {
        let daemon = root.downcast::<DaemonStore>().expect("DaemonStore");
        daemon.update(cx, |daemon, cx| {
            dismiss_splash(daemon);
            daemon.sessions = vec![SessionRow {
                id: session_id.clone(),
                title: "待删除".into(),
                created_at_ms: 1,
                updated_at_ms: 2,
                activity: ActivityState::Idle,
                workspace_id: None,
                cwd: None,
                archived: false,
                handoff_from: None,
                backend: MemberBackend::NativeSession,
                roster: None,
            }];
            daemon.ctx_menu = Some(SidebarCtxMenu {
                target: SidebarCtxTarget::Session {
                    session_id: session_id.clone(),
                    archived: false,
                },
                position: point(px(24.), px(64.)),
                confirm_delete: false,
            });
            cx.notify();
        });

        window.click("ctx-delete", cx);
        daemon.update(cx, |daemon, _| {
            let menu = daemon
                .ctx_menu
                .as_ref()
                .expect("arming click must keep the menu open");
            assert!(menu.confirm_delete, "first click only arms delete");
            assert!(
                daemon.sessions.iter().any(|row| row.id == session_id),
                "session must stay until the confirm click"
            );
        });
        assert!(
            delete_ids(&mut rx).is_empty(),
            "arming click must not send Delete"
        );

        window.click("ctx-delete", cx);
        daemon.update(cx, |daemon, _| {
            assert!(daemon.ctx_menu.is_none());
            assert!(
                daemon.sessions.iter().all(|row| row.id != session_id),
                "confirm click removes the row"
            );
        });
    })
    .expect("window update");

    let deleted = delete_ids(&mut rx);
    assert_eq!(deleted, vec![session_id]);
}
