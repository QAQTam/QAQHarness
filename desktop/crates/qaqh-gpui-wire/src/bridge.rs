//! tokio ↔ gpui 桥（RingingV3：本地 IPC 单连接 + 四类逻辑流）。
//!
//! ## 这一层只做四件事
//!
//! 1. **连接**：`daemon.endpoint` → `V3Client::connect_local` → 握手；断联即重连（显式动作，不静默续命）；
//! 2. **四条流**：控制面（一问一答）/ 会话事件（每选中会话一条）/ Shell PTY（每 tab 一条）/ Blob（收件箱一条）；
//! 3. **域请求直通**：UI 直接构造 `qaqh_protocol` 的强类型请求（零前端 DTO、零方法名字符串）；
//! 4. **本地副作用**：全局事件订阅（零轮询）、快照/翻页、附件上传、定时看门狗。
//!
//! 桥**不翻译业务语义**：`BridgeMsg` 载荷一律是 V3 强类型，渲染口径由 `qaqh-gpui-session` 决定。
//!
//! 模块划分：本文件 = 消息面 + 连接主循环；`streams` = 三条流任务；`requests` = 请求派发；
//! `attach` = 附件与引用内容。

mod attach;
mod messages;
mod requests;
mod streams;

pub use attach::{
    MAX_ATTACHMENT_BYTES, detect_attachment_mime, read_attachment_file, validate_attachment_bytes,
};
pub use messages::{BridgeMsg, BridgeRequest};

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures::StreamExt;
use qaqh_client::v3::V3Client;
use qaqh_protocol::{
    ContentHash, ControlRequest, ControlResponse, SessionId, SessionRequest, SessionResponse,
};
use qaqh_transport::YamuxTransport;

use requests::handle_request;
use streams::{attach_daemon_events, attach_events, spawn_blob_inbox};

/// 首屏尾部窗口（块）；`v3_bridge` 上界 500，超出走 `LoadTranscript` 向上翻页。
pub const TAIL_BLOCKS: u32 = 500;
/// 首屏尾部窗口（回合）。
pub const TAIL_TURNS: u32 = 60;

static CONNECTION_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 主动停机标记：置位后桥循环立即收摊，绝不再断流重连或重新拉起 daemon。
static SHUTTING_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 标记本进程进入停机流程（阻止桥线程在 daemon 关闭瞬间自动重连并复活它）。
pub fn begin_shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
}

fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Acquire)
}

/// 桥内部信号：流任务/请求任务发现连接失效时通知连接属主立即重连（不轮询）。
#[derive(Debug, Clone)]
pub(super) enum BridgeSignal {
    ConnectionLost { generation: u64, detail: String },
}

pub(super) type SignalSender = tokio::sync::mpsc::UnboundedSender<BridgeSignal>;

fn signal_lost(signal: &SignalSender, generation: u64, detail: impl Into<String>) {
    let _ = signal.send(BridgeSignal::ConnectionLost {
        generation,
        detail: detail.into(),
    });
}

/// 当前连接代际（旧连接的流任务回调据此丢弃）。
pub fn connection_generation() -> u64 {
    CONNECTION_GENERATION.load(Ordering::Acquire)
}

fn next_generation() -> u64 {
    CONNECTION_GENERATION.fetch_add(1, Ordering::AcqRel) + 1
}

fn from_connection(sender: &UnboundedSender<BridgeMsg>, generation: u64, message: BridgeMsg) {
    let _ = sender.unbounded_send(BridgeMsg::FromConnection(generation, Box::new(message)));
}

/// 连接状态（UI 徽标）。
#[derive(Clone)]
pub enum ConnectionState {
    Connecting,
    Ready { server_instance_id: String, build_id: String },
    Failed { detail: String },
}

/// 单条命令的投递结果（V3 没有异步回执查询：受理 + 事件流就是权威）。
pub enum DeliveryResult {
    Accepted { command_id: String },
    Rejected(String),
    Unknown(String),
}

/// 附件准备结果：图片与文本统一走内容寻址 blob，**不再 base64 内联**。
pub struct PreparedAttachment {
    pub hash: ContentHash,
    pub len: u64,
    pub mime: String,
    pub display_name: Option<String>,
}

/// Shell 流生命周期（UI 终端坞标签）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellUiStatus {
    Connecting,
    Open,
    /// 本地退订/关闭；进程不受影响（ADR-0028 §D5 断联不 kill）。
    Unsubscribed { reason: String },
    /// 服务端宣告 PTY 结束。
    Terminated { reason: String },
}

/// 一条会话事件流的体检（UI 只用来画"流健康"点）。
#[derive(Debug, Clone, Copy, Default)]
pub struct StreamProgress {
    pub frames: u64,
    pub last_seq: u64,
    pub resync_cycles: u64,
    pub ordering_violations: u64,
    /// 该流已终止（服务端断开/错误）；`false` = 仍在订阅。
    pub ended: bool,
}

fn trace_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("QAQH_GPUI_TRACE").is_some())
}

fn trace(msg: &str) {
    if trace_enabled() {
        eprintln!("[qaqh-gpui] {msg}");
    }
}

fn trace_lazy(make: impl FnOnce() -> String) {
    if trace_enabled() {
        eprintln!("[qaqh-gpui] {}", make());
    }
}

fn send_line(to_ui: &UnboundedSender<BridgeMsg>, text: impl Into<String>) {
    let _ = to_ui.unbounded_send(BridgeMsg::Line(text.into()));
}

fn send_shell_error(to_ui: &UnboundedSender<BridgeMsg>, text: impl Into<String>) {
    let text = text.into();
    send_line(to_ui, text.clone());
    let _ = to_ui.unbounded_send(BridgeMsg::ShellError(text));
}

/// 本机 data root（`daemon.endpoint` 所在目录）。
fn data_root() -> PathBuf {
    qaqh_client::discovery::data_dir()
}

/// 发布渠道：与 `qaqh-core` 的 `daemon_channel()` 同规则。
fn channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

fn abort_task(slot: &mut Option<tokio::task::JoinHandle<()>>) {
    if let Some(handle) = slot.take() {
        handle.abort();
    }
}

/// 桥线程主循环：复用 qaqh-client 的全局 tokio 运行时。
pub fn run(
    to_ui: UnboundedSender<BridgeMsg>,
    requests: UnboundedReceiver<BridgeRequest>,
    client_instance_id: String,
) {
    qaqh_client::runtime_handle().block_on(serve(to_ui, requests, client_instance_id));
}

async fn connect(
    launch_if_missing: bool,
    client_instance_id: &str,
) -> Result<(u64, Arc<V3Client<YamuxTransport>>), String> {
    let root = data_root();
    let channel = channel();
    let generation = next_generation();
    // 实例标识由宿主注入(贯穿重连全程),不再按连接代数临时生成——
    // daemon 侧的在线面板/附着记录才能把同一窗口的重连归并为同一实例。
    let client = V3Client::connect_local(&root, None, &channel, client_instance_id, launch_if_missing)
        .await
        .map_err(|error| format!("V3 连接失败：{error}"))?;
    Ok((generation, Arc::new(client)))
}

async fn call(
    client: &V3Client<YamuxTransport>,
    request: ControlRequest,
) -> Result<ControlResponse, String> {
    client.call(request).await.map_err(|error| error.to_string())
}

async fn establish(
    to_ui: &UnboundedSender<BridgeMsg>,
    blob_task: &mut Option<tokio::task::JoinHandle<()>>,
    client_instance_id: &str,
) -> Result<(u64, Arc<V3Client<YamuxTransport>>), String> {
    let (generation, client) = connect(!is_shutting_down(), client_instance_id).await?;
    let (server_instance_id, build_id, protocol_rev) = match client.server_hello() {
        qaqh_protocol::ServerHello::Accepted {
            server_instance_id,
            build_id,
            protocol_rev,
        } => (server_instance_id.clone(), build_id.clone(), *protocol_rev),
        qaqh_protocol::ServerHello::Rejected(reject) => {
            return Err(format!("握手被拒：{reject:?}"));
        }
    };
    crate::diagnostics::set_build_id(build_id.clone());
    crate::diagnostics::set_epoch(server_instance_id.clone());
    crate::diagnostics::record("connected", None, None, None);
    let _ = to_ui.unbounded_send(BridgeMsg::Connection(ConnectionState::Ready {
        server_instance_id: server_instance_id.clone(),
        build_id: build_id.clone(),
    }));
    send_line(
        to_ui,
        format!("V3 已连接：server={server_instance_id} build={build_id} protocol_rev={protocol_rev}"),
    );
    abort_task(blob_task);
    if let Some(inbox) = client.take_blob_inbox() {
        *blob_task = Some(spawn_blob_inbox(to_ui, generation, inbox));
    }
    Ok((generation, client))
}

/// 先拉权威快照取得 `snapshot.seq` 后立即附着事件流，随后把附属视图（todo/team/工具目录）
/// 扔进后台并发任务——绝不拦在欢迎页首条消息前。
async fn sync_and_attach_events(
    active: &Arc<V3Client<YamuxTransport>>,
    to_ui: &UnboundedSender<BridgeMsg>,
    conn_gen: u64,
    event_task: &mut Option<tokio::task::JoinHandle<()>>,
    session_id: &SessionId,
    fallback_since: u64,
    attach_err_label: &str,
    signal_tx: &SignalSender,
) -> u64 {
    abort_task(event_task);
    let attach_since = requests::fetch_snapshot(active, to_ui, session_id)
        .await
        .unwrap_or(fallback_since);
    match attach_events(active, to_ui, conn_gen, session_id, attach_since, signal_tx.clone()).await {
        Ok(task) => *event_task = Some(task),
        Err(error) => send_line(to_ui, format!("{attach_err_label}：{error}")),
    }
    let aux_client = Arc::clone(active);
    let aux_ui = to_ui.clone();
    let aux_session = session_id.clone();
    tokio::spawn(async move {
        requests::fetch_session_aux(&aux_client, &aux_ui, &aux_session).await;
    });
    attach_since
}

async fn reconnect_cleanup(
    event_task: &mut Option<tokio::task::JoinHandle<()>>,
    daemon_task: &mut Option<tokio::task::JoinHandle<()>>,
    shell_tasks: &Arc<tokio::sync::Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>,
    blob_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    abort_task(event_task);
    abort_task(daemon_task);
    abort_task(blob_task);
    let mut shells = shell_tasks.lock().await;
    for (_, handle) in shells.drain() {
        handle.abort();
    }
}

/// 桥主循环：连接 → 全局事件订阅 + 权威名册 → 并发请求/流（零定时轮询）。
async fn serve(
    to_ui: UnboundedSender<BridgeMsg>,
    mut requests: UnboundedReceiver<BridgeRequest>,
    client_instance_id: String,
) {
    let mut client: Option<Arc<V3Client<YamuxTransport>>> = None;
    let mut conn_gen = 0u64;
    let mut selected: Option<(SessionId, u64)> = None;
    let mut event_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut daemon_task: Option<tokio::task::JoinHandle<()>> = None;
    let shell_tasks: Arc<tokio::sync::Mutex<HashMap<String, tokio::task::JoinHandle<()>>>> =
        Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let mut blob_task: Option<tokio::task::JoinHandle<()>> = None;
    let (signal_tx, mut signal_rx) = tokio::sync::mpsc::unbounded_channel::<BridgeSignal>();
    loop {
        if is_shutting_down() {
            break;
        }
        if client.is_none() {
            let _ = to_ui.unbounded_send(BridgeMsg::Connection(ConnectionState::Connecting));
            match establish(&to_ui, &mut blob_task, &client_instance_id).await {
                Ok((generation, active)) => {
                    conn_gen = generation;
                    // 先订阅全局事件流，再拉权威名册：期间的变更由事件补上（幂等 upsert）。
                    match attach_daemon_events(&active, &to_ui, conn_gen, signal_tx.clone()).await {
                        Ok(task) => daemon_task = Some(task),
                        Err(error) => send_line(&to_ui, format!("全局事件流附着失败：{error}")),
                    }
                    requests::poll_roster(&active, &to_ui).await;
                    if let Some((seed, since_seq)) = selected.clone() {
                        let synced_seq = sync_and_attach_events(
                            &active,
                            &to_ui,
                            conn_gen,
                            &mut event_task,
                            &seed,
                            since_seq,
                            "重新附着失败",
                            &signal_tx,
                        )
                        .await;
                        selected = Some((seed, synced_seq));
                    }
                    client = Some(active);
                }
                Err(error) => {
                    crate::diagnostics::record("connect_failed", None, None, None);
                    let _ = to_ui.unbounded_send(BridgeMsg::Connection(ConnectionState::Failed { detail: error }));
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            continue;
        }
        tokio::select! {
            message = requests.next() => {
                let Some(request) = message else { break };
                match request {
                    BridgeRequest::Reconnect => {
                        reconnect_cleanup(&mut event_task, &mut daemon_task, &shell_tasks, &mut blob_task).await;
                        client = None;
                        conn_gen = 0;
                        let _ = to_ui.unbounded_send(BridgeMsg::Connection(ConnectionState::Connecting));
                    }
                    BridgeRequest::Select { session_id, since_seq } => {
                        selected = Some((session_id.clone(), since_seq));
                        let Some(active) = client.clone() else {
                            abort_task(&mut event_task);
                            continue;
                        };
                        let synced_seq = sync_and_attach_events(
                            &active,
                            &to_ui,
                            conn_gen,
                            &mut event_task,
                            &session_id,
                            since_seq,
                            "附着会话事件流失败",
                            &signal_tx,
                        )
                        .await;
                        selected = Some((session_id, synced_seq));
                    }
                    BridgeRequest::Refill(session_id) => {
                        let Some(active) = client.clone() else {
                            send_line(&to_ui, "连接尚未恢复，请稍后重试");
                            continue;
                        };
                        if let Some((current, fallback_since)) = selected.as_ref()
                            && current == &session_id
                        {
                            let synced_seq = sync_and_attach_events(
                                &active,
                                &to_ui,
                                conn_gen,
                                &mut event_task,
                                &session_id,
                                *fallback_since,
                                "重新附着会话事件流失败",
                                &signal_tx,
                            )
                            .await;
                            selected = Some((session_id, synced_seq));
                        } else {
                            let refill_ui = to_ui.clone();
                            tokio::spawn(async move {
                                let _ = requests::refill(&active, &refill_ui, &session_id).await;
                            });
                        }
                    }
                    other => {
                        let Some(active) = client.clone() else {
                            send_line(&to_ui, "连接尚未恢复，请稍后重试");
                            continue;
                        };
                        let task_ui = to_ui.clone();
                        let task_shells = Arc::clone(&shell_tasks);
                        let task_signal = signal_tx.clone();
                        tokio::spawn(async move {
                            handle_request(Arc::clone(&active), task_ui, conn_gen, task_shells, other).await;
                            if active.is_disconnected() {
                                signal_lost(&task_signal, conn_gen, "控制面连接已断开");
                            }
                        });
                    }
                }
            }
            Some(signal) = signal_rx.recv() => {
                match signal {
                    BridgeSignal::ConnectionLost { generation, detail } => {
                        if generation != conn_gen || client.is_none() {
                            continue;
                        }
                        reconnect_cleanup(&mut event_task, &mut daemon_task, &shell_tasks, &mut blob_task).await;
                        client = None;
                        conn_gen = 0;
                        if is_shutting_down() {
                            break;
                        }
                        let _ = to_ui.unbounded_send(BridgeMsg::Connection(ConnectionState::Failed { detail }));
                    }
                }
            }
        }
    }
    reconnect_cleanup(&mut event_task, &mut daemon_task, &shell_tasks, &mut blob_task).await;
}

/// `--probe`：无 GUI 连通性验证。
pub fn probe() {
    qaqh_client::runtime_handle().block_on(async {
        let instance = format!("qaqh-gpui-probe-{}", std::process::id());
        let (_, client) = match connect(false, &instance).await {
            Ok(connected) => connected,
            Err(error) => {
                println!("qaqh-gpui: {error}");
                return;
            }
        };
        let (build_id, protocol_rev) = match client.server_hello() {
            qaqh_protocol::ServerHello::Accepted {
                build_id,
                protocol_rev,
                ..
            } => (build_id.as_str(), *protocol_rev),
            qaqh_protocol::ServerHello::Rejected(reject) => {
                println!("qaqh-gpui: 握手被拒（{reject:?}）");
                return;
            }
        };
        println!("qaqh-gpui: protocol_rev={protocol_rev} build_id={build_id}");
        println!("daemon 已连接（build_id={build_id}）");
        let listed = call(
            &client,
            ControlRequest::Session(SessionRequest::List { include_archived: true }),
        )
        .await;
        match listed {
            Ok(ControlResponse::Session(SessionResponse::Sessions(list))) => {
                println!("session.list：{} 个会话", list.len());
                for summary in list.iter().take(8) {
                    println!(
                        "  · {} 「{}」",
                        summary.session_id.as_str(),
                        summary.title.as_deref().unwrap_or("(无标题)"),
                    );
                }
            }
            Ok(other) => println!("session.list 回执形状异常：{other:?}"),
            Err(error) => println!("session.list 失败：{error}"),
        }
    });
}

/// 向已运行中的本地守护进程发送优雅停机指令（不主动拉起新 daemon）。
pub fn stop_daemon() -> Result<(), String> {
    begin_shutdown();
    qaqh_client::runtime_handle().block_on(async {
        let instance = format!("qaqh-gpui-stop-{}", std::process::id());
        let client = match tokio::time::timeout(
            Duration::from_secs(3),
            V3Client::connect_local(&data_root(), None, &channel(), &instance, false),
        )
        .await
        {
            Ok(Ok(client)) => client,
            Ok(Err(qaqh_client::v3::ClientError::Endpoint(
                qaqh_client::v3::EndpointError::Rejected(
                    qaqh_protocol::EndpointReject::Unreadable(_),
                ),
            ))) => return Ok(()),
            Ok(Err(qaqh_client::v3::ClientError::Transport(_))) => return Ok(()),
            Ok(Err(error)) => return Err(format!("连接本地 daemon 失败：{error}")),
            Err(_) => return Err("连接本地 daemon 超时".into()),
        };
        let reply = tokio::time::timeout(
            Duration::from_secs(5),
            call(
                &client,
                ControlRequest::System(qaqh_protocol::SystemRequest::Stop { graceful: true }),
            ),
        )
        .await;
        match reply {
            Ok(Ok(ControlResponse::System(qaqh_protocol::SystemResponse::StopAck {
                accepted: true,
                ..
            }))) => Ok(()),
            Ok(Err(error)) if error.contains("传输层") => Ok(()),
            Ok(Ok(ControlResponse::System(qaqh_protocol::SystemResponse::StopAck {
                accepted: false,
                reason,
            }))) => Err(reason.unwrap_or_else(|| "daemon 拒绝停机".into())),
            Ok(Ok(other)) => Err(format!("daemon 停机回执异常：{other:?}")),
            Ok(Err(error)) => Err(format!("daemon 停机请求失败：{error}")),
            Err(_) => Err("等待 daemon 停机回执超时".into()),
        }
    })
}
