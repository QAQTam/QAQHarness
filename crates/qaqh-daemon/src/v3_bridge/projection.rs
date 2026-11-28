//! SessionOwner → RingingV3 事件直通(v4.10 P5-1:owner 帧已是
//! `qaqh_ringing_v3::SessionEventFrame`,零结构翻译)。
//!
//! 直通纪律:除 `TimelineTruncated`(权威 `timeline_epoch` 进代际簿)与
//! `PinnedCompactionChanged`(同步 SessionRuntime 内存摘要)两处簿记外,
//! 帧原样 `runtime.emit`;旧 contract→v3 投影(events/timeline)已随 P5-1
//! 拆除,残余 content/views 辅助只服务仍在读契约类型的 team 面,物理拆除
//! 留 P5-4。

mod content;
mod epoch;
mod views;

use std::sync::Arc;
use std::time::Duration;

use qaqh_ringing_runtime::RingingHub;
use qaqh_ringing_v3::{self as v3, SessionEvent};
use qaqh_runtime::QaqhService;

use crate::v3_server::session_runtime::SessionRuntime;
use crate::v3_server::state::ServerState;

use epoch::{RemovalGuard, removal_receiver, set_epoch};

pub(crate) use content::{content_ref, image_from_b64};
pub(crate) use epoch::{epoch, notify_removed};
pub(crate) use views::{exec_view, interaction_view, tool_call_view};

pub(crate) async fn run(
    service: QaqhService,
    state: Arc<ServerState>,
    // v4.10 P5-1 直通后投影不再经 hub 换 blob;参数保留装配面形状,P5-4 随
    // content/views 辅助一并收窄。
    _hub: Arc<RingingHub>,
    session_id: &qaqh_core_vocab::SessionId,
    ready: tokio::sync::watch::Sender<bool>,
) -> Result<(), String> {
    let runtime = state
        .session(session_id)
        .ok_or_else(|| format!("session runtime missing: {session_id}"))?;
    let _removal_guard = RemovalGuard::new(session_id.clone());
    let mut removed = removal_receiver(session_id);
    let owner = service.owners().get_or_create(session_id.as_str());
    let mut last_seq = owner.current_seq().checked_sub(1);
    let mut attach = owner.attach_after(last_seq);
    if attach.replay.gap {
        return Err(format!("owner attach replay gap for {session_id}"));
    }
    // v4.10 P5-1:代际权威在 DB(`sessions.timeline_epoch`);运行时簿初值恒 1,
    // 首次投影以 DB 权威值对齐,截断事件随后自带权威代际直通覆盖。
    let mut epoch = match service
        .owners()
        .db()
        .read_blocking({
            let raw = session_id.as_str().to_string();
            move |conn| qaqh_session::db::sessions::timeline_epoch(conn, &raw)
        }) {
        Ok(db_epoch) => db_epoch,
        Err(error) => {
            return Err(format!("owner epoch read for {session_id} failed: {error}"));
        }
    };
    set_epoch(session_id, epoch);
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
        project_frame(&runtime, frame, &mut epoch);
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
                            project_frame(&runtime, frame, &mut epoch);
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
                project_frame(&runtime, frame, &mut epoch);
            }
        }
    }
}

/// v3 帧直通:仅代际簿与内存摘要两处簿记,其余原样出线(零结构翻译)。
fn project_frame(
    runtime: &Arc<SessionRuntime>,
    frame: v3::SessionEventFrame,
    epoch: &mut u64,
) {
    if let SessionEvent::TimelineTruncated { timeline_epoch, .. } = &frame.event {
        *epoch = *timeline_epoch;
        set_epoch(&runtime.id, *epoch);
        runtime.emit(frame.event);
        return;
    }
    if let SessionEvent::PinnedCompactionChanged { summary, .. } = &frame.event {
        // 内存侧摘要仍由 runtime 持有(快照/首屏共享),事件透传前先同步。
        if let Some(compact) = summary.clone() {
            runtime.compact(compact);
        }
        runtime.emit(frame.event);
        return;
    }
    runtime.emit(frame.event);
}
