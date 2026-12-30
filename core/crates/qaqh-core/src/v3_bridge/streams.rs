use std::sync::Arc;

use bytes::Bytes;
use qaqh_protocol::SessionId;
use qaqh_protocol::{
    BlobTransferRole, DaemonEvent, DaemonEventFrame, DeliveryClass, FrameMeta, ResyncReason,
    SessionEvent, SessionEventFrame, ShellOutputFrame, StreamAttach, StreamKind,
};
use qaqh_transport::write_frame;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;

use super::{RealBackend, blob, shell};
use crate::v3_server::bus::DeltaCoalescer;
use crate::v3_server::facade::StreamFacade;
use crate::v3_server::identity::{ConnectionIdentity, Scope};
use crate::v3_server::now_ms;
use crate::v3_server::state::ServerState;

const MAX_CLIENT_UPLOAD_BLOB_BYTES: u64 = 64 * 1024 * 1024;

/// 全局事件按连接身份严格过滤（Fail-Closed）：
/// - 主设备作用域（Owner）：全量可见；
/// - 已配对设备作用域（Device）：只看该设备已被授权的会话，且管理面事件（工作区/配置/MCP）一律不可见。
fn daemon_event_visible(
    state: &ServerState,
    identity: &ConnectionIdentity,
    event: &DaemonEvent,
) -> bool {
    match identity.scope {
        Scope::Owner => true,
        Scope::Device => match event {
            DaemonEvent::SessionUpserted { session } => state
                .session(&session.session_id)
                .is_some_and(|runtime| runtime.can_access(&identity.device)),
            DaemonEvent::SessionActivityChanged { session_id, .. } => state
                .session(session_id)
                .is_some_and(|runtime| runtime.can_access(&identity.device)),
            DaemonEvent::SessionRemoved { session_id } => state
                .session(session_id)
                .is_some_and(|runtime| runtime.can_access(&identity.device)),
            DaemonEvent::WorkspacesChanged
            | DaemonEvent::WorkspaceCloneUpdated(_)
            | DaemonEvent::ConfigChanged
            | DaemonEvent::ProvidersChanged
            | DaemonEvent::McpStatusChanged => false,
        },
    }
}

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&flag| flag).await;
}

async fn write_resync_required<S: AsyncWrite + Unpin>(
    stream: &mut S,
    seq: u64,
    epoch: u64,
    session_id: SessionId,
) {
    let frame = SessionEventFrame {
        meta: FrameMeta {
            seq,
            server_ts_ms: now_ms(),
            delivery: DeliveryClass::Reliable,
        },
        event: SessionEvent::ResyncRequired {
            session_id,
            reason: ResyncReason::CursorGap,
            timeline_epoch: epoch,
        },
    };
    let _ = write_frame(stream, &frame).await;
}

async fn write_cursor_gap<S: AsyncWrite + Unpin>(
    stream: &mut S,
    kind: StreamKind,
    attach_seq: u64,
    epoch: u64,
    session_id: SessionId,
) {
    let attach = StreamAttach {
        stream: kind,
        seq: attach_seq,
        timeline_epoch: epoch,
    };
    if write_frame(stream, &attach).await.is_err() {
        return;
    }
    write_resync_required(stream, attach_seq, epoch, session_id).await;
}

async fn write_frames<S: AsyncWrite + Unpin>(
    stream: &mut S,
    frames: Vec<Arc<SessionEventFrame>>,
) -> bool {
    for frame in frames {
        if write_frame(stream, frame.as_ref()).await.is_err() {
            return false;
        }
    }
    true
}

fn accept_frame(
    last_seq: &mut u64,
    frame: Arc<SessionEventFrame>,
) -> Result<Option<Arc<SessionEventFrame>>, ()> {
    if frame.meta.seq <= *last_seq {
        return Ok(None);
    }
    let expected = last_seq.checked_add(1).ok_or(())?;
    if frame.meta.seq != expected {
        return Err(());
    }
    *last_seq = frame.meta.seq;
    Ok(Some(frame))
}

impl StreamFacade for RealBackend {
    async fn serve_session_events<S>(
        &self,
        mut stream: S,
        identity: Arc<ConnectionIdentity>,
        session_id: SessionId,
        since_seq: u64,
        mut cancel: watch::Receiver<bool>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Ok(Some(session)) = self.ensure_session_runtime(&session_id).await else {
            log::warn!("v3_session_events: 没有会话 `{session_id}`");
            return;
        };
        if !session.can_access(&identity.device) {
            log::warn!("v3_session_events: 设备越权访问会话 `{session_id}`");
            return;
        }
        let owner = self.service.owners().get_or_create(session_id.as_str());
        let make_kind = || StreamKind::SessionEvents {
            session_id: session_id.clone(),
            since_seq,
        };
        let epoch = session.epoch();
        let attached = owner.attach_after(Some(since_seq));
        let attach_seq = attached.attach_seq;
        if since_seq > attach_seq || attached.replay.gap {
            if since_seq > attach_seq {
                log::info!("v3_session_events: 游标 {since_seq} 超过服务端水位 {attach_seq}");
            } else {
                log::info!("v3_session_events: 会话 `{session_id}` 回放尾已跌出可用窗口");
            }
            write_cursor_gap(&mut stream, make_kind(), attach_seq, epoch, session_id).await;
            return;
        }
        let attach = StreamAttach {
            stream: make_kind(),
            seq: attach_seq,
            timeline_epoch: epoch,
        };
        if write_frame(&mut stream, &attach).await.is_err() {
            return;
        }
        let mut last_seq = since_seq;
        let mut coalescer = DeltaCoalescer::new();
        let mut out = Vec::new();
        for frame in attached.replay.frames {
            match accept_frame(&mut last_seq, frame) {
                Ok(Some(frame)) => out.extend(coalescer.push(frame)),
                Ok(None) => {}
                Err(()) => {
                    write_resync_required(&mut stream, owner.current_seq(), epoch, session_id)
                        .await;
                    return;
                }
            }
        }
        out.extend(coalescer.flush());
        if !write_frames(&mut stream, out).await {
            return;
        }
        let mut live = attached.receiver;
        loop {
            let next = tokio::select! {
                biased;
                _ = wait_true(&mut cancel) => return,
                maybe = live.recv() => match maybe {
                    Ok(frame) => frame,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let replay = owner.replay_after(Some(last_seq));
                        if replay.gap {
                            write_resync_required(
                                &mut stream,
                                owner.current_seq(),
                                epoch,
                                session_id,
                            )
                            .await;
                            return;
                        }
                        let mut out = Vec::new();
                        for frame in replay.frames {
                            match accept_frame(&mut last_seq, frame) {
                                Ok(Some(frame)) => out.extend(coalescer.push(frame)),
                                Ok(None) => {}
                                Err(()) => {
                                    write_resync_required(
                                        &mut stream,
                                        owner.current_seq(),
                                        epoch,
                                        session_id,
                                    )
                                    .await;
                                    return;
                                }
                            }
                        }
                        out.extend(coalescer.flush());
                        if !write_frames(&mut stream, out).await {
                            return;
                        }
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            };
            let mut batch = vec![next];
            while let Ok(frame) = live.try_recv() {
                batch.push(frame);
                if batch.len() >= 64 {
                    break;
                }
            }
            let mut out = Vec::new();
            let mut removed = false;
            for frame in batch {
                match accept_frame(&mut last_seq, frame) {
                    Ok(Some(frame)) => {
                        if matches!(frame.event, SessionEvent::SessionRemoved { .. }) {
                            removed = true;
                        }
                        out.extend(coalescer.push(frame));
                    }
                    Ok(None) => {}
                    Err(()) => {
                        write_resync_required(
                            &mut stream,
                            owner.current_seq(),
                            epoch,
                            session_id,
                        )
                        .await;
                        return;
                    }
                }
            }
            out.extend(coalescer.flush());
            if !write_frames(&mut stream, out).await {
                return;
            }
            if removed {
                return;
            }
        }
    }

    async fn serve_daemon_events<S>(
        &self,
        mut stream: S,
        identity: Arc<ConnectionIdentity>,
        mut cancel: watch::Receiver<bool>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let attach = StreamAttach {
            stream: StreamKind::DaemonEvents,
            seq: 0,
            timeline_epoch: 0,
        };
        if write_frame(&mut stream, &attach).await.is_err() {
            return;
        }
        let mut live = self.state.subscribe_daemon_events();
        let mut seq = 0u64;
        loop {
            let event = tokio::select! {
                biased;
                _ = wait_true(&mut cancel) => return,
                maybe = live.recv() => match maybe {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(dropped)) => {
                        // 事件缺口：绝不静默跳过（Fail-Closed），直接断流让前端重连重取权威快照。
                        log::warn!("v3_daemon_events: 订阅滞后丢弃 {dropped} 帧，断流待重连重同步");
                        return;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            };
            if !daemon_event_visible(&self.state, &identity, &event) {
                continue;
            }
            seq += 1;
            let frame = DaemonEventFrame {
                meta: FrameMeta {
                    seq,
                    server_ts_ms: now_ms(),
                    delivery: DeliveryClass::Reliable,
                },
                event,
            };
            if write_frame(&mut stream, &frame).await.is_err() {
                return;
            }
        }
    }

    async fn serve_shell_pty<S>(
        &self,
        mut stream: S,
        identity: Arc<ConnectionIdentity>,
        shell_id: String,
        from_offset: u64,
        mut cancel: watch::Receiver<bool>,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        if shell::authorize_shell(self, &identity, &shell_id).await.is_err() {
            return;
        }
        let owner = identity.device_id.clone();
        let attached = self
            .service
            .shell_attach(&owner, &shell_id, from_offset)
            .await;
        let Ok(attached) = attached else {
            return;
        };
        if write_frame(
            &mut stream,
            &StreamAttach {
                stream: StreamKind::ShellPty {
                    shell_id: shell_id.clone(),
                    from_offset,
                },
                seq: attached.next_offset,
                timeline_epoch: 0,
            },
        )
        .await
        .is_err()
        {
            return;
        }
        let mut seq = 0u64;
        if !attached.replay.is_empty() {
            seq += 1;
            let start = attached.from_offset;
            let frame = ShellOutputFrame {
                meta: FrameMeta {
                    seq,
                    server_ts_ms: now_ms(),
                    delivery: DeliveryClass::Reliable,
                },
                start_offset: start,
                end_offset: start + attached.replay.len() as u64,
                bytes: Bytes::from(attached.replay),
            };
            if write_frame(&mut stream, &frame).await.is_err() {
                return;
            }
        }
        let mut frames = attached.frames;
        let mut stopped = attached.stopped;
        loop {
            let next = tokio::select! {
                biased;
                _ = wait_true(&mut cancel) => break,
                _ = stopped.wait_for(|reason| reason.is_some()) => break,
                frame = frames.recv() => match frame {
                    Ok(frame) => frame,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(_) => break,
                },
            };
            seq += 1;
            let start = next.offset;
            let frame = ShellOutputFrame {
                meta: FrameMeta {
                    seq,
                    server_ts_ms: now_ms(),
                    delivery: DeliveryClass::Reliable,
                },
                start_offset: start,
                end_offset: start + next.bytes.len() as u64,
                bytes: Bytes::copy_from_slice(&next.bytes),
            };
            if write_frame(&mut stream, &frame).await.is_err() {
                break;
            }
        }
    }

    async fn serve_client_blob<S>(
        &self,
        mut stream: S,
        identity: Arc<ConnectionIdentity>,
        role: BlobTransferRole,
    ) where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        match role {
            BlobTransferRole::ServerPush => {}
            BlobTransferRole::ClientFetch { hash } => {
                if !blob::can_fetch(self, &identity, &hash).await {
                    return;
                }
                let owners = match self.hub.content_sessions_async(&hash.to_hex()).await {
                    Ok(owners) => owners,
                    Err(error) => {
                        log::error!("v3 blob owners lookup failed: {error}");
                        return;
                    }
                };
                let mut len = None;
                for owner in owners {
                    match self.hub.get_content_async(&owner, &hash.to_hex()).await {
                        Ok(Some(entry)) => {
                            len = Some(entry.bytes.len() as u64);
                            break;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            log::error!("v3 blob content lookup failed: {error}");
                            return;
                        }
                    }
                }
                let Some(len) = len else {
                    return;
                };
                let _ = self.push_blob(&mut stream, hash, len).await;
            }
            BlobTransferRole::ClientUpload {
                session_id,
                hash,
                len,
            } => {
                let allowed = self
                    .ensure_session_runtime(&session_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|session| session.can_access(&identity.device));
                if !allowed || len > MAX_CLIENT_UPLOAD_BLOB_BYTES {
                    let _ = write_frame(&mut stream, &false).await;
                    return;
                }
                let ok = blob::receive_upload(self, &mut stream, session_id, hash, len).await;
                let _ = write_frame(&mut stream, &ok).await;
            }
        }
    }

    fn teardown(
        &self,
        identity: &ConnectionIdentity,
        sessions: &std::collections::BTreeSet<SessionId>,
    ) {
        for session_id in sessions {
            if let Some(session) = self.state.session(session_id) {
                session.detach(&identity.device, &identity.client_instance_id);
            }
        }
    }
}
