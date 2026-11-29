//! SessionOwner → RingingV3 事件直通泵（v4.10 P5-1 建立;P5-4 自 `projection`
//! 更名收敛:contract→v3 投影辅助已全部拆除,本模块只剩帧直通与删除守卫）。
//!
//! 直通纪律:除 `PinnedCompactionChanged`（同步 SessionRuntime 内存摘要）一处
//! 簿记外,帧原样 `runtime.emit`;代际权威在 DB 与 `SessionRuntime`
//! （`timeline_epoch` 随截断事件直通覆盖,无二级簿）。

use std::sync::Arc;
use std::time::Duration;

use qaqh_core_vocab::SessionId;
use qaqh_ringing_v3::SessionEvent;
use qaqh_runtime::QaqhService;

use crate::v3_server::session_runtime::SessionRuntime;
use crate::v3_server::state::ServerState;

static REMOVALS: std::sync::OnceLock<
    std::sync::Mutex<HashMap<SessionId, tokio::sync::watch::Sender<bool>>>,
> = std::sync::OnceLock::new();

use std::collections::HashMap;

pub(crate) fn notify_removed(session_id: &SessionId) {
    let mut removals = REMOVALS
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(sender) = removals.remove(session_id) {
        let _ = sender.send_replace(true);
    }
}

fn removal_receiver(session_id: &SessionId) -> tokio::sync::watch::Receiver<bool> {
    let mut removals = REMOVALS
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(sender) = removals.get(session_id) {
        return sender.subscribe();
    }
    let (sender, receiver) = tokio::sync::watch::channel(false);
    removals.insert(session_id.clone(), sender);
    receiver
}

/// 泵存活守卫：会话删除（`notify_removed`）或泵自身退出时,清理在册状态。
struct RemovalGuard(SessionId);

impl Drop for RemovalGuard {
    fn drop(&mut self) {
        if let Some(removals) = REMOVALS.get() {
            removals
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(&self.0);
        }
    }
}

pub(crate) async fn run(
    service: QaqhService,
    state: Arc<ServerState>,
    session_id: &SessionId,
    ready: tokio::sync::watch::Sender<bool>,
) -> Result<(), String> {
    let runtime = state
        .session(session_id)
        .ok_or_else(|| format!("session runtime missing: {session_id}"))?;
    let _removal_guard = RemovalGuard(session_id.clone());
    let mut removed = removal_receiver(session_id);
    let owner = service.owners().get_or_create(session_id.as_str());
    let mut last_seq = owner.current_seq().checked_sub(1);
    let mut attach = owner.attach_after(last_seq);
    if attach.replay.gap {
        return Err(format!("owner attach replay gap for {session_id}"));
    }
    for frame in attach.replay.frames {
        if last_seq.is_some_and(|seq| frame.meta.seq <= seq) {
            continue;
        }
        let expected = last_seq
            .map_or(Some(0), |seq| seq.checked_add(1))
            .ok_or("owner replay sequence overflow")?;
        if frame.meta.seq != expected {
            return Err(format!(
                "owner replay sequence gap: {expected} -> {}",
                frame.meta.seq
            ));
        }
        last_seq = Some(frame.meta.seq);
        project_frame(&runtime, frame);
    }
    ready.send_replace(true);
    let mut poll = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = removed.changed() => { if *removed.borrow() { return Ok(()); } }
            _ = poll.tick() => {
                let id = session_id.as_str().to_string();
                let db = service.owners().db().clone();
                let exists = tokio::task::spawn_blocking(move || {
                    db.read_blocking(|conn| qaqh_session::db::sessions::session_exists(conn, &id))
                }).await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
                if !exists {
                    if state.session(session_id).is_some() {
                        runtime.emit(SessionEvent::SessionRemoved { session_id: session_id.clone() });
                    }
                    return Ok(());
                }
            }
            frame = attach.receiver.recv() => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let replay = owner.replay_after(last_seq);
                        if replay.gap { return Err(format!("owner replay gap for {session_id}")); }
                        for frame in replay.frames {
                            if last_seq.is_some_and(|seq| frame.meta.seq <= seq) { continue; }
                            let expected = last_seq
                                .map_or(Some(0), |seq| seq.checked_add(1))
                                .ok_or("owner replay sequence overflow")?;
                            if frame.meta.seq != expected { return Err(format!("owner replay sequence gap: {expected} -> {}", frame.meta.seq)); }
                            last_seq = Some(frame.meta.seq);
                            project_frame(&runtime, frame);
                        }
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
                };
                if last_seq.is_some_and(|seq| frame.meta.seq <= seq) {
                    continue;
                }
                let expected = last_seq
                    .map_or(Some(0), |seq| seq.checked_add(1))
                    .ok_or("owner sequence overflow")?;
                if frame.meta.seq != expected {
                    return Err(format!("owner sequence gap: {expected} -> {}", frame.meta.seq));
                }
                last_seq = Some(frame.meta.seq);
                project_frame(&runtime, frame);
            }
        }
    }
}

/// v3 帧直通:仅内存摘要一处簿记,其余原样出线(零结构翻译)。
fn project_frame(runtime: &Arc<SessionRuntime>, frame: qaqh_ringing_v3::SessionEventFrame) {
    if let SessionEvent::PinnedCompactionChanged { summary, .. } = &frame.event {
        // 内存侧摘要仍由 runtime 持有(快照/首屏共享),事件透传前先同步。
        if let Some(compact) = summary.clone() {
            runtime.compact(compact);
        }
    }
    runtime.emit(frame.event);
}
