//! Non-UI fault-injection and load hooks only (compiled with `--features acceptance`).
//! Real UI actions (select, draft, send, settings, theme, resize) moved to
//! `gpui_kit::driver` via `desktop/scripts/acceptance.py` (ADR-0096 Phase 3).
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui_kit::Context;
use qaqh_gpui_session::store::StreamState;
use qaqh_gpui_shell::daemon::DaemonStore;
use qaqh_gpui_wire::bridge::{BridgeRequest, ConnectionState};
use qaqh_protocol::{BlockId, BlockKind};
use serde::Deserialize;
use serde_json::json;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
struct Control {
    sequence: u64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    FailSend,
    Retry,
    Reconnect,
    Refill,
    LongSession { entries: usize },
    Attach { path: PathBuf },
}

pub fn poll(
    daemon: &mut DaemonStore,
    window: &mut gpui_kit::Window,
    cx: &mut Context<DaemonStore>,
) {
    let args: Vec<_> = std::env::args().collect();
    let Some(index) = args.iter().position(|arg| arg == "--acceptance-root") else {
        return;
    };
    let root = PathBuf::from(args.get(index + 1).expect("acceptance root"));
    assert!(root.is_absolute());
    assert_eq!(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        Some(root.join("config")),
        "acceptance requires isolated config"
    );
    let mut error = None;
    if let Ok(bytes) = std::fs::read(root.join("control.json")) {
        match serde_json::from_slice::<Control>(&bytes) {
            Ok(control) if control.sequence > SEQUENCE.load(Ordering::Relaxed) => {
                SEQUENCE.store(control.sequence, Ordering::Relaxed);
                match control.action {
                    Action::Reconnect => {
                        let _ = daemon.requests.unbounded_send(BridgeRequest::Reconnect);
                    }
                    action => {
                        if let Some(store) = daemon.current.clone() {
                            store.update(cx, |store, cx| {
                                match action {
                                    Action::FailSend => store.simulate_closed_bridge(window, cx),
                                    Action::Retry => store.retry_message(),
                                    Action::Refill => {
                                        store.snapshot_pending = true;
                                        let _ = store
                                            .requests()
                                            .unbounded_send(BridgeRequest::Refill(
                                                store.session_id.clone(),
                                            ));
                                    }
                                    Action::Attach { path } => {
                                        store.attachment_state.begin_upload();
                                        let _ = store.requests().unbounded_send(
                                            BridgeRequest::AttachFile {
                                                session_id: store.session_id.clone(),
                                                path,
                                            },
                                        );
                                    }
                                    Action::LongSession { entries } => {
                                        let template = store
                                            .entries
                                            .iter()
                                            .find(|entry| entry.kind == BlockKind::User)
                                            .cloned()
                                            .expect("real input fixture");
                                        for index in 0..entries {
                                            let mut entry = template.clone();
                                            entry.block_id = BlockId::new(format!("load-{index}"))
                                                .expect("valid block id");
                                            store.entries.push(entry);
                                        }
                                        store.timeline_list.reset(store.entries.len() + 1);
                                        store.timeline_list.scroll_to_end();
                                    }
                                    Action::Reconnect => unreachable!(),
                                }
                                cx.notify();
                            });
                        }
                    }
                }
                cx.notify();
            }
            Ok(_) => {}
            Err(err) => error = Some(err.to_string()),
        }
    }
    let current = daemon.current.as_ref().map(|store| {
        let store = store.read(cx);
        json!({
            "id": store.session_id,
            "draft": store.composer.read(cx).value().to_string(),
            "entries": store.entries.len(),
            "snapshot_pending": store.snapshot_pending,
            "stream_open": matches!(store.stream, StreamState::Open),
            "outbox": store.outbox,
            "images": store.images.len(),
            "attachments": store.attachments.len(),
            "attachment_pending": store.attachment_state.is_pending(),
            "error": store.operation_error,
        })
    });
    let state = json!({
        "sequence": SEQUENCE.load(Ordering::Relaxed),
        "error": error,
        "current": current,
        "last_line": daemon.lines.last(),
        "connected": matches!(daemon.connection, ConnectionState::Ready { .. }),
        "sessions": daemon.sessions.len(),
        "workspaces": daemon.workspaces.len(),
        "cached_sessions": daemon.stores.len(),
    });
    let temporary = root.join("observed.tmp");
    std::fs::write(&temporary, serde_json::to_vec(&state).expect("state JSON"))
        .expect("write acceptance state");
    std::fs::rename(temporary, root.join("observed.json")).expect("publish acceptance state");
}
