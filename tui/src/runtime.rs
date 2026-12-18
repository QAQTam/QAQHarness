//! 运行时适配层：`qaqh_client::v3::V3Client` ↔ 本仓 `RuntimeMsg`。
//!
//! 连接生命周期**不由本仓实现**——端点发现、按需拉起 `qaqh serve`、握手校验
//! （ALPN + 协议指纹）、四类逻辑流的多路复用全部由 `qaqh-client` 承担
//! （`ADR-0042` 铁律 4）。本文件只剩四件事：
//!
//! 1. 把一次 `V3Client::connect_local` 的结果换成本仓的 [`ConnEvent`]；
//! 2. 给每个被跟踪的会话起一条 `SessionEvents` 流，把帧转投为
//!    [`RuntimeMsg::SessionEvent`]，并在断流后**按最后 `seq` 续订**（`since_seq`
//!    回放尾追是协议原语，不在客户端自造缓冲）；
//! 3. 把 app 维护的 session_id 集合 diff 成 `start_stream` / `abort_stream`；
//! 4. 暴露唯一 RPC 出口 [`Runtime::call`]（控制面一问一答）。
//!
//! **不做的事**：不重放、不合成事件、不猜状态。缺帧只有一条合法处置——由 app
//! 收 `ResyncRequired` 后重取快照（`SessionRequest::GetSessionSnapshot`）。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use futures::StreamExt as _;
use qaqh_client::v3::{V3Client, YamuxTransport};
use qaqh_protocol::{
    ClientKind, ControlRequest, ControlResponse, SessionEventFrame, SessionId,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// 流重连的退避起点与上限。
const STREAM_RETRY_MIN: Duration = Duration::from_millis(200);
const STREAM_RETRY_MAX: Duration = Duration::from_secs(10);

/// `ClientInstanceId` 的落盘形态（进程内只铸一次，重连复用同一身份）。
const CLIENT_INSTANCE_ENV: &str = "QAQH_TUI_CLIENT_INSTANCE_ID";

/// 流身份（诊断与「哪条流刚恢复」记账用）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StreamKey {
    /// 某会话的 `SessionEvents` 单流（单会话单 `seq`，绝不跨会话共用）。
    Session(String),
}

/// 连接相位事件。
#[derive(Debug, Clone)]
pub enum ConnEvent {
    /// 正在建立连接（冷启动 / 手动重连中）。
    Opening,
    /// 已握手成功。`epoch` = 服务端 `build_id`（用来识别「换了 daemon」）。
    Ready {
        /// 服务端构建 id。
        epoch: String,
        /// 与上一次连接相比是否换了 daemon（app 据此 re-baseline）。
        epoch_changed: bool,
    },
    /// 与 daemon 失联（控制面调用失败或流整体不可用）——可由用户触发重连。
    Lost(String),
    /// 某条流报了非致命问题（断流重连中）。
    StreamIssue {
        /// 流身份。
        stream: StreamKey,
        /// 可读原因。
        error: String,
    },
    /// 某条流重新建立——**它自己**那条 `StreamIssue` 的对应恢复信号。
    StreamRecovered {
        /// 流身份。
        stream: StreamKey,
    },
}

/// 运行时报文（app 消费）。
#[derive(Debug)]
pub enum RuntimeMsg {
    /// 连接相位变化。
    Conn(ConnEvent),
    /// 一条权威会话事件帧（单会话单流）。
    SessionEvent {
        /// 会话 id（字符串形态，与 app 的 tab 键同语言）。
        session_id: String,
        /// 帧。
        frame: Box<SessionEventFrame>,
    },
    /// 某会话的事件流刚建立（或重连成功）：app 应（重新）取一次快照对齐。
    SessionStreamOpen {
        /// 会话 id。
        session_id: String,
    },
}

/// 本客户端连的是谁。V3 本地 IPC 是唯一形态：远端走配对（`PairingRequest`），
/// 不再是「自己拼一个 HTTPS 地址 + Bearer」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectTarget {
    /// 本地 daemon（`daemon.endpoint` 发现 + 可选自动拉起 `qaqh serve`）。
    Local {
        /// 缺失时是否拉起。
        launch_daemon_if_missing: bool,
    },
}

impl ConnectTarget {
    /// 状态栏与 `/remote` 页的连接说明行。
    pub fn describe(&self) -> String {
        match self {
            Self::Local {
                launch_daemon_if_missing: true,
            } => "本地 daemon（可自动拉起）".to_string(),
            Self::Local {
                launch_daemon_if_missing: false,
            } => "本地 daemon（仅连接已有实例）".to_string(),
        }
    }

    fn launch(&self) -> bool {
        matches!(
            self,
            Self::Local {
                launch_daemon_if_missing,
            } if *launch_daemon_if_missing
        )
    }
}

/// 发布渠道：与 daemon 的 `daemon.endpoint.channel` 强校验（跨渠道一律拒绝）。
///
/// 与桌面端同一条规则（`qaqh-gpui-wire::bridge::channel`）：显式环境变量优先，
/// 否则 dev 构建连 `dev`、release 连接 `stable`。
fn channel() -> String {
    std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    })
}

/// 生命周期属主。
pub struct Runtime {
    /// 当前客户端。**只有测试替身**会是 `None`：生产路径 `start`/`rebuild`
    /// 始终有值，所以 [`Runtime::client`] 可以 `expect`；「没有连接也要照跑」的
    /// 路径走 [`Runtime::client_opt`]。
    client: RwLock<Option<Arc<V3Client<YamuxTransport>>>>,
    msg_tx: mpsc::UnboundedSender<RuntimeMsg>,
    /// app 当前跟踪的 session_id 集（重连后据此恢复事件流）。
    tracked: Mutex<HashSet<String>>,
    /// 每个会话一条事件流泵；重定向/停止都在这里 abort。
    streams: Mutex<HashMap<String, JoinHandle<()>>>,
    /// 重建串行化：并发重建会得到两个客户端、两套流。
    rebuilding: AtomicBool,
    /// 每次重建递增；旧泵据此退出（防止旧连接的回调继续投递）。
    generation: AtomicU64,
    /// 连接目标（`--no-spawn` 决定是否允许拉起 daemon）。
    target: Mutex<ConnectTarget>,
    /// 逻辑壳层身份：daemon 把在线面板与附着记录挂在 `client_instance_id`
    /// 名下，**进程内只铸一次**——重连复用同一身份，daemon 侧才能把同一窗口的
    /// 重连归并为同一实例（`ADR-0042` 铁律 5）。
    client_instance_id: String,
    #[cfg(test)]
    recorded_starts: Mutex<Vec<(String, u64)>>,
}

impl Runtime {
    /// 连接 daemon 并启动运行时。失败即返回（调用方决定如何提示）。
    pub async fn start(
        msg_tx: mpsc::UnboundedSender<RuntimeMsg>,
        target: ConnectTarget,
    ) -> Result<Arc<Self>, String> {
        let client_instance_id = std::env::var(CLIENT_INSTANCE_ENV)
            .ok()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let (client, epoch) = Self::connect(&target, &client_instance_id).await?;

        let runtime = Arc::new(Self {
            client: RwLock::new(Some(client)),
            msg_tx: msg_tx.clone(),
            tracked: Mutex::new(HashSet::new()),
            streams: Mutex::new(HashMap::new()),
            rebuilding: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            target: Mutex::new(target),
            client_instance_id,
            #[cfg(test)]
            recorded_starts: Mutex::new(Vec::new()),
        });

        let _ = msg_tx.send(RuntimeMsg::Conn(ConnEvent::Ready {
            epoch,
            epoch_changed: false,
        }));
        Ok(runtime)
    }

    async fn connect(
        target: &ConnectTarget,
        client_instance_id: &str,
    ) -> Result<(Arc<V3Client<YamuxTransport>>, String), String> {
        let root = qaqh_client::data_dir();
        let client = V3Client::connect_local(
            &root,
            None,
            &channel(),
            client_instance_id,
            target.launch(),
        )
        .await
        .map_err(|error| format!("V3 连接失败：{error}"))?;
        // `ClientKind` 只有 Desktop/Mobile/Headless 三档：TUI 是本地交互式原生壳，
        // 归 Desktop（它只影响在线面板的展示分组，不参与鉴权）。
        let epoch = match client.server_hello() {
            qaqh_protocol::ServerHello::Accepted { build_id, .. } => build_id.clone(),
            qaqh_protocol::ServerHello::Rejected(reject) => {
                return Err(format!("握手被拒：{:?}", reject.reason));
            }
        };
        let _ = ClientKind::Desktop;
        Ok((Arc::new(client), epoch))
    }

    /// 当前连接目标（状态栏与 `/remote` 页读它）。
    pub fn current_target(&self) -> ConnectTarget {
        self.target.lock().expect("target lock").clone()
    }



    /// 当前客户端；没有连接时返回 `None`（只有测试替身会这样）。
    pub fn client_opt(&self) -> Option<Arc<V3Client<YamuxTransport>>> {
        self.client.read().expect("client lock").clone()
    }

    /// 控制面一问一答（**唯一 RPC 出口**）。
    ///
    /// 失败时把传输层错误就地转成 `ConnEvent::Lost`：V3 的客户端不会自愈握手，
    /// 断了就是断了，让用户看见并手动重连，而不是在后台无限重试假装还在线。
    pub async fn call(&self, request: ControlRequest) -> Result<ControlResponse, String> {
        let Some(client) = self.client_opt() else {
            return Err("尚未连接 daemon".to_string());
        };
        match client.call(request).await {
            Ok(response) => Ok(response),
            Err(error) => {
                if matches!(
                    error,
                    qaqh_client::v3::ClientError::Transport(_)
                        | qaqh_client::v3::ClientError::Frame(_)
                        | qaqh_client::v3::ClientError::StreamRejected
                ) {
                    let _ = self.msg_tx.send(RuntimeMsg::Conn(ConnEvent::Lost(
                        error.to_string(),
                    )));
                }
                Err(error.to_string())
            }
        }
    }

    /// diff 出要开/要停的会话事件流。
    pub fn set_tracked_session_ids(&self, session_ids: Vec<String>) {
        let (to_add, to_remove) = {
            let mut guard = self.tracked.lock().expect("tracked lock");
            let wanted: HashSet<String> = session_ids.into_iter().collect();
            let add: Vec<String> = wanted.difference(&guard).cloned().collect();
            let remove: Vec<String> = guard.difference(&wanted).cloned().collect();
            *guard = wanted;
            (add, remove)
        };
        for session_id in to_remove {
            self.abort_stream(&session_id);
        }
        for session_id in to_add {
            self.start_stream(session_id, 0);
        }
    }

    /// 从指定 `since` 重新订阅某会话（`ResyncRequired` / 快照重取后由 app 驱动）。
    pub fn restart_stream(&self, session_id: &str, since_seq: u64) {
        self.start_stream(session_id.to_string(), since_seq);
    }

    /// 停止指定会话的事件流，等待权威快照落地后再按新水位重订。
    pub fn stop_stream(&self, session_id: &str) {
        self.abort_stream(session_id);
    }

    #[cfg(test)]
    pub(crate) fn take_recorded_starts(&self) -> Vec<(String, u64)> {
        std::mem::take(&mut *self.recorded_starts.lock().expect("recorded_starts"))
    }

    fn abort_stream(&self, session_id: &str) {
        if let Some(handle) = self.streams.lock().expect("streams lock").remove(session_id) {
            handle.abort();
        }
    }

    fn start_stream(&self, session_id: String, since_seq: u64) {
        #[cfg(test)]
        self.recorded_starts
            .lock()
            .expect("recorded_starts")
            .push((session_id.clone(), since_seq));
        let Some(client) = self.client_opt() else {
            return;
        };
        let msg_tx = self.msg_tx.clone();
        let generation = self.generation.load(Ordering::SeqCst);
        let task_session = session_id.clone();
        let handle = tokio::spawn(async move {
            stream_loop(client, msg_tx, task_session, since_seq, generation).await;
        });
        if let Some(previous) = self
            .streams
            .lock()
            .expect("streams lock")
            .insert(session_id, handle)
        {
            previous.abort();
        }
    }


    pub async fn shutdown(&self) {
        for (_, handle) in self.streams.lock().expect("streams lock").drain() {
            handle.abort();
        }
        // V3 客户端没有显式 close：连接随 `Arc` 释放关闭（accept 任务在 Drop 里收）。
        *self.client.write().expect("client lock") = None;
    }

    /// **手动重连**：重建客户端并恢复跟踪的会话流。
    pub async fn rebuild(&self) -> Result<(), String> {
        if self
            .rebuilding
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("重连已在进行中".into());
        }
        let result = self.rebuild_inner().await;
        self.rebuilding.store(false, Ordering::SeqCst);
        result
    }

    async fn rebuild_inner(&self) -> Result<(), String> {
        let _ = self.msg_tx.send(RuntimeMsg::Conn(ConnEvent::Opening));
        for (_, handle) in self.streams.lock().expect("streams lock").drain() {
            handle.abort();
        }
        let target = self.current_target();
        let (client, epoch) = Self::connect(&target, &self.client_instance_id).await?;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *self.client.write().expect("client lock") = Some(client);
        let _ = self.msg_tx.send(RuntimeMsg::Conn(ConnEvent::Ready {
            epoch,
            epoch_changed: true,
        }));

        // 旧代数的泵已 abort；新连接的会话流从 0 重新续订（daemon 侧回放尾追
        // 由 `since_seq` 决定，app 会因 `SessionStreamOpen` 重取快照对齐）。
        let session_ids: Vec<String> = self
            .tracked
            .lock()
            .expect("tracked lock")
            .iter()
            .cloned()
            .collect();
        for session_id in session_ids {
            self.start_stream(session_id, 0);
        }
        let _ = generation;
        Ok(())
    }

    /// **测试替身**：没有连接的 `Runtime`，供 `App` 层按键/事件路径的单测使用。
    #[cfg(test)]
    pub fn stub_for_test() -> Arc<Self> {
        Self::stub_with_target(ConnectTarget::Local {
            launch_daemon_if_missing: false,
        })
    }


    #[cfg(test)]
    fn stub_with_target(target: ConnectTarget) -> Arc<Self> {
        let (msg_tx, _rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            client: RwLock::new(None),
            msg_tx,
            tracked: Mutex::new(HashSet::new()),
            streams: Mutex::new(HashMap::new()),
            rebuilding: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            target: Mutex::new(target),
            client_instance_id: "test-instance".to_string(),
            #[cfg(test)]
            recorded_starts: Mutex::new(Vec::new()),
        })
    }
}

/// 单会话事件流泵：断流按最后 `seq` 续订，退避指数增长到上限。
///
/// 终止条件只有两个：消息通道关闭（UI 退出）或任务被 abort（换连接/取消跟踪）。
async fn stream_loop(
    client: Arc<V3Client<YamuxTransport>>,
    msg_tx: mpsc::UnboundedSender<RuntimeMsg>,
    session_id: String,
    mut since_seq: u64,
    generation: u64,
) {
    let Ok(session) = SessionId::new(&session_id) else {
        let _ = msg_tx.send(RuntimeMsg::Conn(ConnEvent::StreamIssue {
            stream: StreamKey::Session(session_id),
            error: "会话 id 不合法".to_string(),
        }));
        return;
    };
    let _ = generation;
    let mut backoff = STREAM_RETRY_MIN;
    loop {
        if msg_tx.is_closed() {
            return;
        }
        match client.attach_session(&session, since_seq).await {
            Ok(stream) => {
                backoff = STREAM_RETRY_MIN;
                if msg_tx
                    .send(RuntimeMsg::SessionStreamOpen {
                        session_id: session_id.clone(),
                    })
                    .is_err()
                {
                    return;
                }
                let _ = msg_tx.send(RuntimeMsg::Conn(ConnEvent::StreamRecovered {
                    stream: StreamKey::Session(session_id.clone()),
                }));
                let mut frames = Box::pin(stream.into_frame_stream());
                while let Some(item) = frames.next().await {
                    match item {
                        Ok(frame) => {
                            since_seq = frame.meta.seq;
                            let is_resync = matches!(
                                frame.event,
                                qaqh_protocol::SessionEvent::ResyncRequired { .. }
                            );
                            if msg_tx
                                .send(RuntimeMsg::SessionEvent {
                                    session_id: session_id.clone(),
                                    frame: Box::new(frame),
                                })
                                .is_err()
                            {
                                return;
                            }
                            if is_resync {
                                // 流水位已失效：立即退出旧泵，等待 App 拉完权威快照后
                                // 再以 `snapshot.seq` 显式 `restart_stream`，绝不用旧水位空转重试。
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = msg_tx.send(RuntimeMsg::Conn(ConnEvent::StreamIssue {
                                stream: StreamKey::Session(session_id.clone()),
                                error: error.to_string(),
                            }));
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                let _ = msg_tx.send(RuntimeMsg::Conn(ConnEvent::StreamIssue {
                    stream: StreamKey::Session(session_id.clone()),
                    error: error.to_string(),
                }));
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(STREAM_RETRY_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 目标描述是状态栏与 `/remote` 页的唯一文案来源：拉起与否必须可见。
    #[test]
    fn connect_target_describes_launch_policy() {
        let spawn = ConnectTarget::Local {
            launch_daemon_if_missing: true,
        };
        let attach_only = ConnectTarget::Local {
            launch_daemon_if_missing: false,
        };
        assert!(spawn.describe().contains("自动拉起"));
        assert!(!attach_only.describe().contains("自动拉起"));
        assert!(spawn.launch());
        assert!(!attach_only.launch());
    }

    /// 跟踪集合的 diff 必须幂等：同一集合重复设置不产生任何增删。
    #[test]
    fn tracked_session_set_is_idempotent() {
        let runtime = Runtime::stub_for_test();
        runtime.set_tracked_session_ids(vec!["a".into(), "b".into()]);
        assert_eq!(
            runtime.tracked.lock().expect("tracked").len(),
            2,
            "第一次设置应记入跟踪集合"
        );
        // 替身没有连接，流泵不会被真正启动；集合本身仍是权威账本。
        runtime.set_tracked_session_ids(vec!["b".into(), "a".into()]);
        assert_eq!(runtime.tracked.lock().expect("tracked").len(), 2);
        runtime.set_tracked_session_ids(Vec::new());
        assert!(runtime.tracked.lock().expect("tracked").is_empty());
    }

    /// 没有连接的替身：`call` 必须 fail-closed 地报错，而不是静默成功。
    #[tokio::test]
    async fn stub_runtime_fails_closed_on_call() {
        let runtime = Runtime::stub_for_test();
        assert!(runtime.client_opt().is_none());
        let error = runtime
            .call(ControlRequest::System(qaqh_protocol::SystemRequest::Health))
            .await
            .expect_err("无连接必须报错");
        assert!(error.contains("尚未连接"), "{error}");
    }
}
/// **端到端联调**（真本地 `qaqh serve`）：发现 → 握手 → 控制面 RPC → 会话事件流。
///
/// 前置：`QAQH_E2E_CORE_BIN` 指向已构建的 `qaqh`（`just build-core debug` 的产物，
/// `just test-tui-e2e` 会自动喂）。没有它时本测试**不做假绿**：打印跳过原因并返回
/// ——这是「外部二进制缺失」的前置条件，不是被测代码的失败模式（那些全在同一
/// 文件里的其它测试里断言）。
#[cfg(test)]
mod e2e {
    use std::path::PathBuf;

    use qaqh_protocol::{
        ControlRequest, ControlResponse, SessionRequest, SessionResponse, SystemRequest,
        SystemResponse,
    };

    fn core_bin() -> Option<PathBuf> {
        std::env::var_os("QAQH_E2E_CORE_BIN")
            .map(PathBuf::from)
            .filter(|path| path.is_file())
    }

    /// 数据根必须命名为 `qaqh`（`qaqh-config::platform` 的路径守卫）且 0700。
    fn data_root() -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("qaqh-tui-e2e-{}", std::process::id()))
            .join("qaqh");
        let _ = std::fs::remove_dir_all(root.parent().expect("parent"));
        std::fs::create_dir_all(&root).expect("创建数据目录");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
        }
        root
    }

    #[tokio::test]
    async fn handshake_and_control_plane_against_real_daemon() {
        let Some(core) = core_bin() else {
            eprintln!(
                "跳过 V3 端到端联调：未设置 QAQH_E2E_CORE_BIN（先 `just build-core debug`，\
                 再 `just test-tui-e2e`）"
            );
            return;
        };
        let root = data_root();
        let mut child = std::process::Command::new(&core)
            .arg("serve")
            .env("QAQH_DATA_DIR", &root)
            .env("QAQH_CHANNEL", "dev")
            .env("RUST_BACKTRACE", "0")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("启动 qaqh serve");

        // 等端点发布（服务端写完 daemon.endpoint 才算可连）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let published = qaqh_client::v3::resolve_daemon_endpoint(&root, "dev", None).is_ok();
            if published || std::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }

        let client = qaqh_client::v3::V3Client::connect_local(
            &root,
            None,
            "dev",
            &format!("tui-e2e-{}", std::process::id()),
            false,
        )
        .await
        .expect("V3 握手");

        match client.call(ControlRequest::System(SystemRequest::Version)).await {
            Ok(ControlResponse::System(SystemResponse::Version { build_id, protocol_rev })) => {
                assert!(!build_id.is_empty(), "build_id 不得为空");
                assert!(protocol_rev > 0, "协议修订号必须为正");
            }
            other => panic!("Version 回执形状不符：{other:?}"),
        }
        match client.call(ControlRequest::System(SystemRequest::Health)).await {
            Ok(ControlResponse::System(SystemResponse::Health { peers, .. })) => {
                assert!(peers >= 1, "至少本客户端在线");
            }
            other => panic!("Health 回执形状不符：{other:?}"),
        }
        match client
            .call(ControlRequest::Session(SessionRequest::List {
                include_archived: true,
            }))
            .await
        {
            Ok(ControlResponse::Session(SessionResponse::Sessions(sessions))) => {
                assert!(sessions.is_empty(), "全新数据根不应有会话");
            }
            other => panic!("会话列表回执形状不符：{other:?}"),
        }

        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(root.parent().expect("parent"));
    }
}
