
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use qaqh_protocol::SessionId;
use qaqh_protocol::{
    BlobTransferRole, ClientHello, ControlCall, ControlReply, ControlRequest, ControlResponse,
    ErrorCode, HandshakeReject, PROTOCOL_FINGERPRINT, PROTOCOL_REV, ServerHello, StreamKind,
    SystemResponse, verify_handshake,
};
use qaqh_transport::{MuxError, MuxTransport, read_frame, write_frame};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use super::V3Server;
use super::error::{ServerError, rpc};
use super::facade::{BlobPush, CallContext, V3Backend};
use super::identity::ConnectionIdentity;
use super::receipts::ReceiptStart;
use super::util::lock;

async fn wait_true(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|&flag| flag).await;
}

pub(crate) struct ConnectionState {
    control_claimed: AtomicBool,
    identity: std::sync::Mutex<Option<Arc<ConnectionIdentity>>>,
    cancel: watch::Sender<bool>,
    blob_pushes: mpsc::UnboundedSender<BlobPush>,

    attached_sessions: Arc<std::sync::Mutex<std::collections::BTreeSet<SessionId>>>,
}

impl ConnectionState {
    pub(crate) fn new() -> (
        Arc<Self>,
        watch::Receiver<bool>,
        mpsc::UnboundedReceiver<BlobPush>,
    ) {
        let (cancel, cancel_rx) = watch::channel(false);
        let (blob_pushes, blob_rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                control_claimed: AtomicBool::new(false),
                identity: std::sync::Mutex::new(None),
                cancel,
                blob_pushes,
                attached_sessions: Arc::new(std::sync::Mutex::new(
                    std::collections::BTreeSet::new(),
                )),
            }),
            cancel_rx,
            blob_rx,
        )
    }

    fn identity(&self) -> Option<Arc<ConnectionIdentity>> {
        lock(&self.identity).clone()
    }

    fn set_identity(&self, identity: Arc<ConnectionIdentity>) {
        *lock(&self.identity) = Some(identity);
    }

    fn subscribe_cancel(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }

    pub(crate) fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    fn blob_sender(&self) -> mpsc::UnboundedSender<BlobPush> {
        self.blob_pushes.clone()
    }

    fn attached_sessions(&self) -> Arc<std::sync::Mutex<std::collections::BTreeSet<SessionId>>> {
        Arc::clone(&self.attached_sessions)
    }

    fn teardown<B: V3Backend>(&self, backend: &B) {
        let Some(identity) = self.identity() else {
            return;
        };
        backend.teardown(&identity, &lock(&self.attached_sessions));
    }
}

impl<T: MuxTransport, B: V3Backend> V3Server<T, B> {

    pub(crate) async fn serve(self: Arc<Self>) -> Result<(), ServerError> {
        self.state.peers.fetch_add(1, Ordering::Relaxed);
        let (connection, cancel_rx, blob_rx) = ConnectionState::new();
        let mut tasks = JoinSet::new();
        tasks.spawn(blob_pump(
            Arc::clone(&self),
            Arc::clone(&connection),
            blob_rx,
            connection.subscribe_cancel(),
        ));
        let result = accept_loop(
            Arc::clone(&self),
            Arc::clone(&connection),
            cancel_rx,
            &mut tasks,
        )
        .await;
        connection.cancel();
        tasks.shutdown().await;
        connection.teardown(&self.backend);
        self.state.peers.fetch_sub(1, Ordering::Relaxed);
        result
    }
}

async fn accept_loop<T: MuxTransport, B: V3Backend>(
    server: Arc<V3Server<T, B>>,
    connection: Arc<ConnectionState>,
    mut cancel: watch::Receiver<bool>,
    tasks: &mut JoinSet<()>,
) -> Result<(), ServerError> {
    loop {
        let accepted = tokio::select! {
            biased;
            _ = wait_true(&mut cancel) => return Ok(()),
            accepted = server.transport.accept_bi() => accepted,
        };
        match accepted {
            Ok(stream) => {
                let server = Arc::clone(&server);
                let connection = Arc::clone(&connection);
                tasks.spawn(async move { serve_stream(server, stream, connection).await });
            }
            Err(MuxError::Closed) => return Ok(()),
            Err(error) => return Err(ServerError::Mux(error)),
        }
    }
}

async fn blob_pump<T: MuxTransport, B: V3Backend>(
    server: Arc<V3Server<T, B>>,
    connection: Arc<ConnectionState>,
    mut requests: mpsc::UnboundedReceiver<BlobPush>,
    mut cancel: watch::Receiver<bool>,
) {
    let mut broadcast = server.state.push_bus.subscribe();
    loop {
        let (push, from_broadcast) = tokio::select! {
            biased;
            _ = wait_true(&mut cancel) => return,
            maybe = requests.recv() => match maybe {
                Some(push) => (push, false),
                None => return,
            },
            broadcasted = broadcast.recv() => match broadcasted {
                Ok(push) => (push, true),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return,
            },
        };

        let Some(identity) = connection.identity() else {
            continue;
        };
        if identity.is_revoked() {
            return;
        }
        let Some(session) = server.state.session(&push.session_id) else {
            continue;
        };
        if !session.can_access(&identity.device) {
            continue;
        }
        if from_broadcast && !lock(&connection.attached_sessions).contains(&push.session_id) {
            continue;
        }

        let mut stream = match server.transport.open_bi().await {
            Ok(stream) => stream,
            Err(error) => {
                log::warn!("v3_blob: 开 BlobTransfer 流失败：{error}");
                return;
            }
        };
        if let Err(error) = write_frame(
            &mut stream,
            &StreamKind::BlobTransfer {
                role: BlobTransferRole::ServerPush,
            },
        )
        .await
        {
            log::warn!("v3_blob: 写流头失败：{error}");
            return;
        }
        match server
            .backend
            .push_blob(&mut stream, push.hash, push.len)
            .await
        {
            Ok(bytes) => {
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut stream).await;
                log::debug!("v3_blob: 推送 {} 字节", bytes);
            }
            Err(error) => log::warn!("v3_blob: 推送失败：{error:?}"),
        }
    }
}

async fn serve_stream<T: MuxTransport, B: V3Backend>(
    server: Arc<V3Server<T, B>>,
    mut stream: T::BiStream,
    connection: Arc<ConnectionState>,
) {
    let kind: StreamKind = match read_frame(&mut stream).await {
        Ok(kind) => kind,
        Err(error) => {
            log::debug!("v3_conn: 首帧不可读（{error}），关流");
            return;
        }
    };
    match kind {
        StreamKind::Control => {

            if connection.control_claimed.swap(true, Ordering::SeqCst) {
                log::warn!("v3_conn: 第二条 Control 流被拒（一问一答面必须单流）");
                return;
            }
            let Some(identity) = handshake(&server, &mut stream).await else {
                return;
            };
            connection.set_identity(Arc::clone(&identity));

            let mut revoked = identity.revoked.clone();
            let mut conn_cancel = connection.subscribe_cancel();
            let cancel_handle = Arc::clone(&connection);
            tokio::spawn(async move {
                tokio::select! {
                    _ = wait_true(&mut revoked) => cancel_handle.cancel(),
                    _ = wait_true(&mut conn_cancel) => {}
                }
            });
            serve_control(Arc::clone(&server), stream, identity, connection).await;
        }
        StreamKind::SessionEvents {
            session_id,
            since_seq,
        } => {
            let Some(identity) = connection.identity() else {
                log::warn!("v3_conn: 未认证连接试图开 SessionEvents 流");
                return;
            };
            if identity.is_revoked() {
                return;
            }
            server
                .backend
                .serve_session_events(
                    stream,
                    identity,
                    session_id,
                    since_seq,
                    connection.subscribe_cancel(),
                )
                .await;
        }
        StreamKind::DaemonEvents => {
            let Some(identity) = connection.identity() else {
                log::warn!("v3_conn: 未认证连接试图开 DaemonEvents 流");
                return;
            };
            if identity.is_revoked() {
                return;
            }
            server
                .backend
                .serve_daemon_events(stream, identity, connection.subscribe_cancel())
                .await;
        }
        StreamKind::ShellPty {
            shell_id,
            from_offset,
        } => {
            let Some(identity) = connection.identity() else {
                log::warn!("v3_conn: 未认证连接试图开 ShellPty 流");
                return;
            };
            if identity.is_revoked() {
                return;
            }
            server
                .backend
                .serve_shell_pty(
                    stream,
                    identity,
                    shell_id,
                    from_offset,
                    connection.subscribe_cancel(),
                )
                .await;
        }
        StreamKind::BlobTransfer { role } => {
            let Some(identity) = connection.identity() else {
                log::warn!("v3_conn: 未认证连接试图开 BlobTransfer 流");
                return;
            };
            if identity.is_revoked() {
                return;
            }
            server
                .backend
                .serve_client_blob(stream, identity, role)
                .await;
        }
    }
}

async fn handshake<T: MuxTransport, B: V3Backend>(
    server: &V3Server<T, B>,
    stream: &mut T::BiStream,
) -> Option<Arc<ConnectionIdentity>> {
    let hello: ClientHello = match read_frame(stream).await {
        Ok(hello) => hello,
        Err(error) => {
            log::debug!("v3_conn: 客户端首帧不可读（{error}）");
            return None;
        }
    };
    let accepted = match verify_handshake(
        &hello,
        &server.state.config.server_instance_id,
        &server.state.config.build_id,
    ) {
        ServerHello::Rejected(reject) => {
            let _ = write_frame(stream, &ServerHello::Rejected(reject)).await;
            return None;
        }
        accepted => accepted,
    };
    match server.state.identity.authenticate(&hello) {
        Ok(identity) => {
            if write_frame(stream, &accepted).await.is_err() {
                return None;
            }
            Some(Arc::new(identity))
        }
        Err(reason) => {
            let reject = HandshakeReject {
                reason,
                server_rev: PROTOCOL_REV,
                server_fingerprint: PROTOCOL_FINGERPRINT,
            };
            let _ = write_frame(stream, &ServerHello::Rejected(reject)).await;
            None
        }
    }
}

/// 控制面同时在飞上限（每条连接）。
const MAX_INFLIGHT_CONTROL_CALLS: usize = 64;

async fn serve_control<T: MuxTransport, B: V3Backend>(
    server: Arc<V3Server<T, B>>,
    stream: T::BiStream,
    identity: Arc<ConnectionIdentity>,
    connection: Arc<ConnectionState>,
) {
    let context = CallContext {
        identity: Arc::clone(&identity),
        blob_pushes: connection.blob_sender(),
        attached_sessions: connection.attached_sessions(),
    };
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (reply_tx, mut reply_rx) = mpsc::channel::<ControlReply>(MAX_INFLIGHT_CONTROL_CALLS);
    let inflight = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT_CONTROL_CALLS));

    // 写半流：顺序写回执（复用 FrameBuffer），首条 Terminal 回执 flush 后收摊。
    let writer_connection = Arc::clone(&connection);
    let writer_server = Arc::clone(&server);
    let mut writer_cancel = connection.subscribe_cancel();
    let mut writer_task = tokio::spawn(async move {
        let mut scratch = qaqh_transport::framing::FrameBuffer::new();
        loop {
            let reply = tokio::select! {
                biased;
                _ = wait_true(&mut writer_cancel) => break,
                next = reply_rx.recv() => match next {
                    Some(reply) => reply,
                    None => break,
                },
            };
            let terminal_stop = matches!(
                &reply.response,
                ControlResponse::System(SystemResponse::StopAck { accepted: true, .. })
            );
            if let Err(error) =
                qaqh_transport::framing::write_frame_buffered(&mut writer, &reply, &mut scratch)
                    .await
            {
                log::debug!("v3_conn: 回执写失败（{error}），整条连接收摊");
                writer_connection.cancel();
                break;
            }
            if terminal_stop {
                writer_server.backend.request_shutdown();
                writer_connection.cancel();
                break;
            }
        }
    });

    // 读循环：按帧并发派发，慢请求（公网 / 探活）绝不阻塞后续控制面 RPC。
    let mut tasks = JoinSet::new();
    let mut reader_stop = connection.subscribe_cancel();
    loop {
        let permit = tokio::select! {
            biased;
            _ = wait_true(&mut reader_stop) => {
                log::info!("v3_conn: 连接已取消（吊销/停机），控制面收流");
                break;
            }
            permit = inflight.clone().acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                if joined.is_err() {
                    log::debug!("v3_conn: 控制面执行任务 panic");
                }
                continue;
            }
        };
        // 优先收割已完成任务（不额外等待帧）。
        while let Some(joined) = tasks.try_join_next() {
            if joined.is_err() {
                log::debug!("v3_conn: 控制面执行任务 panic");
            }
        }
        let call: ControlCall = tokio::select! {
            biased;
            _ = wait_true(&mut reader_stop) => break,
            frame = read_frame(&mut reader) => match frame {
                Ok(call) => call,
                Err(error) => {
                    log::debug!("v3_conn: 控制面收流（{error}），整条连接收摊");
                    connection.cancel();
                    break;
                }
            },
        };
        let server = Arc::clone(&server);
        let task_context = context.clone();
        let reply_tx = reply_tx.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let reply = execute(&server, &task_context, call).await;
            let _ = reply_tx.send(reply).await;
        });
    }
    // 连接收流：等在飞任务自然收敛（不回包则丢弃），再收写半流。
    while tasks.join_next().await.is_some() {}
    drop(reply_tx);
    if tokio::time::timeout(std::time::Duration::from_secs(2), &mut writer_task)
        .await
        .is_err()
    {
        writer_task.abort();
    }
}

async fn execute<T: MuxTransport, B: V3Backend>(
    server: &V3Server<T, B>,
    context: &CallContext,
    call: ControlCall,
) -> ControlReply {
    let device = &context.identity.device;
    let command_id = call.command_id.clone();
    // 只读查询：天然幂等且应取最新视图，不进入回执表（零 SQLite 读写）。
    if !call.request.is_mutating() {
        let response = server.dispatch(context, call.request).await;
        return ControlReply {
            command_id,
            response,
        };
    }
    let fingerprint = request_fingerprint(&call.request);
    let pairing_secret = matches!(
        &call.request,
        ControlRequest::Pairing(
            qaqh_protocol::PairingRequest::CreateInvite { .. }
                | qaqh_protocol::PairingRequest::Redeem { .. }
        )
    );
    let replayable_pairing_secret = matches!(
        &call.request,
        ControlRequest::Pairing(qaqh_protocol::PairingRequest::CreateInvite { .. })
    );
    let mut request = Some(call.request);
    let mut retries = 0u32;
    loop {
        match server.state.receipts.begin(device, &command_id) {
            ReceiptStart::Duplicate(reply) => return (*reply).clone(),
            ReceiptStart::Fresh { publish } => {
                let Some(consumed) = request.take() else {
                    server.state.receipts.abandon(device, &command_id);
                    return ControlReply {
                        command_id,
                        response: ControlResponse::Error(rpc(
                            ErrorCode::Internal,
                            "同一 command_id 重入但请求已消耗",
                        )),
                    };
                };
                let replay = match server
                    .backend
                    .admit_receipt(device, &command_id, &fingerprint)
                    .await
                {
                    Ok(crate::v3_server::facade::ReceiptAdmission::Fresh) => None,
                    Ok(crate::v3_server::facade::ReceiptAdmission::Replay(reply)) => Some(reply),
                    Err(error) => {
                        server.state.receipts.abandon(device, &command_id);
                        return ControlReply {
                            command_id,
                            response: ControlResponse::Error(error),
                        };
                    }
                };
                if let Some(reply) = replay {
                    return (*server.state.receipts.finish(
                        device,
                        &command_id,
                        reply,
                        &publish,
                    ))
                    .clone();
                }
                let response = server.dispatch(context, consumed).await;
                let reply = ControlReply {
                    command_id: command_id.clone(),
                    response,
                };
                if pairing_secret {
                    if replayable_pairing_secret {
                        return (*server.state.receipts.finish(
                            device,
                            &command_id,
                            reply,
                            &publish,
                        ))
                        .clone();
                    }
                    server.state.receipts.abandon(device, &command_id);
                    return reply;
                }
                if let Err(error) = server
                    .backend
                    .persist_receipt(device, &command_id, &reply)
                    .await
                {
                    server.state.receipts.abandon(device, &command_id);
                    return ControlReply {
                        command_id,
                        response: ControlResponse::Error(error),
                    };
                }
                return (*server
                    .state
                    .receipts
                    .finish(device, &command_id, reply, &publish))
                .clone();
            }
            ReceiptStart::Wait(mut receiver) => match receiver.changed().await {
                Ok(()) => {
                    if let Some(reply) = receiver.borrow().clone() {
                        return (*reply).clone();
                    }
                }
                Err(_) => {
                    server.state.receipts.abandon(device, &command_id);
                    retries += 1;
                    if retries > 3 {
                        return ControlReply {
                            command_id,
                            response: ControlResponse::Error(rpc(
                                ErrorCode::Unavailable,
                                "同一 command_id 的并发执行反复中断，请重试",
                            )),
                        };
                    }
                }
            },
        }
    }
}

fn request_fingerprint(request: &ControlRequest) -> String {
    // postcard 字节哈希：Debug 格式对 Bytes 做逐字节十进制展开（≈4× 膨胀），
    // 热路径上每次写命令都白付一份格式化 + 更长的 SHA-256 输入。
    let bytes = postcard::to_allocvec(request)
        .expect("ControlRequest postcard 序列化不可失败（无映射类型）");
    qaqh_config_schema::image_store::sha256_hex(&bytes)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use qaqh_transport::{MuxConfig, duplex::duplex_pair_with_buffer};

    use super::*;
    use crate::v3_server::harness;

    #[test]
    fn request_fingerprint_is_a_digest_without_plaintext_secrets() {
        let request = ControlRequest::Pairing(qaqh_protocol::PairingRequest::Redeem {
            code: "one-time-secret".into(),
            client_kind: qaqh_protocol::ClientKind::Mobile,
        });
        let fingerprint = request_fingerprint(&request);
        assert_eq!(fingerprint.len(), 64);
        assert!(!fingerprint.contains("one-time-secret"));
        assert_eq!(
            fingerprint,
            request_fingerprint(&request)
        );
    }

    #[tokio::test]
    async fn closing_control_joins_backpressured_stream_tasks() {
        let (client_transport, server_transport) =
            duplex_pair_with_buffer(MuxConfig::default(), 8 * 1024);
        let state = harness::state();
        let session = harness::session_for(&state, &harness::owner_device());
        let (server, server_task) =
            harness::spawn_server(server_transport, Arc::clone(&state)).await;
        let client = harness::connect(client_transport, harness::owner_hello("stream-join")).await;
        let transport = client.transport().clone();
        let events = client
            .attach_session(&session.id, 0)
            .await
            .expect("attach event stream");
        let block = harness::block(99);
        let payload = "x".repeat(2048);
        for _ in 0..4096 {
            session.emit(harness::answer(&session.id, &block, payload.clone()));
        }
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }

        drop(client);
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server must stop after control closes")
            .expect("server task")
            .expect("server loop");
        assert_eq!(
            Arc::strong_count(&server),
            1,
            "a backpressured stream survived connection teardown"
        );
        drop(events);
        drop(transport);
    }

    /// 宪法 #12 红→绿：控制面并发多路复用——慢只读请求（400ms）在飞期间，
    /// 同一连接上的 Health 必须在 150ms 内返回（旧串行实现会被堵约 400ms）。
    #[tokio::test]
    async fn control_reader_dispatches_slow_read_request_without_head_of_line_blocking() {
        let (client_transport, server_transport) =
            duplex_pair_with_buffer(MuxConfig::default(), 64 * 1024);
        let state = harness::state();
        let backend = harness::SlowBackend {
            inner: crate::v3_server::facade::SkeletonBackend::new(Arc::clone(&state)),
            list_delay: Duration::from_millis(400),
        };
        let server = crate::v3_server::V3Server::with_backend(
            server_transport,
            Arc::clone(&state),
            backend,
        );
        let server_task = tokio::spawn(Arc::clone(&server).serve());
        let client = Arc::new(
            harness::connect(
                client_transport,
                harness::owner_hello("control-mux-concurrency"),
            )
            .await,
        );
        let slow_client = Arc::clone(&client);
        let slow = tokio::spawn(async move {
            slow_client
                .call(ControlRequest::Session(qaqh_protocol::SessionRequest::List {
                    include_archived: true,
                }))
                .await
        });
        // 让慢请求先占据一个服务端处理任务。
        tokio::time::sleep(Duration::from_millis(60)).await;
        let started = tokio::time::Instant::now();
        client
            .call(ControlRequest::System(qaqh_protocol::SystemRequest::Health))
            .await
            .expect("并发的 Health 必须成功");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(150),
            "慢只读请求不得阻塞同连接的 Health（实测 {elapsed:?}）"
        );
        assert!(
            !slow.is_finished(),
            "Health 返回时慢请求仍应在飞，证明服务端真并发派发"
        );
        slow.await.expect("slow task").expect("slow list");
        drop(client);
        server_task.await.expect("server task").expect("server loop");
    }
}
