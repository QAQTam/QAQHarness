//! RootActor 与 RootHandle（v4.10 P5-3 冻结签名逐字落地）。
//!
//! `RootHandle` 是树的外部句柄：`tx` 投递 [`RootMsg`]，`activity` 提供纯内存
//! 活动快照（`session.activity` / `is_loaded` / `is_tool_surface_frozen` 的
//! 无阻塞亚毫秒读——快照条目携带该树的 loop 句柄，状态读是 loop 上的纯内存
//! 读，既不阻塞在 Actor 消息上，也没有跨消息的陈旧窗口）。
//!
//! 同步调用方（daemon 全部经 `spawn_blocking`、测试裸线程）经
//! `async_rt::block_on_host` 等待回执；该桥在 Tokio worker 上误用会当场
//! panic——刻意的响法（与 `qaqh_tool_core::async_rt` 模块注一致）。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use qaqh_ringing::RingingWorkerCommandEnvelope;

use crate::actors::TreeRegistryLock;
use crate::error::{QaqhError, QaqhResult};
use crate::registry::{AgentRegistry, SpawnedSubagentInfo, SubagentSpawnOptions};

/// 每树消息通道容量。终态通知有满通道兜底（见 [`RootHandle::notify_terminal`]），
/// 请求-回执消息天然被调用方串行化，256 对单树消费速率绰绰有余。
const ROOT_MSG_CAPACITY: usize = 256;

// ── v4.10 P5-3 §1.1 冻结签名（逐字） ─────────────────────────────────────

#[derive(Clone)]
pub struct RootHandle {
    pub(crate) root_id: qaqh_core_vocab::SessionId,
    pub(crate) tx: tokio::sync::mpsc::Sender<RootMsg>,
    /// 纯内存只读活动快照（供 `session.activity` / `is_loaded` /
    /// `is_tool_surface_frozen` 无阻塞亚毫秒读）。
    pub(crate) activity: Arc<RwLock<RootActivitySnapshot>>,
    /// D1-1 §2：事件驱动活动快照 cells 单权威（SessionLoop `EmitActivity`
    /// 事件单写，`directory.activities()` 无锁读；已卸载会话由
    /// `refresh_activity` 回收）。
    pub(crate) cells: ActivityCells,
}

/// 会话活动快照单元（D1-1 §2.2 冻结签名）：事件发射驱动，非查询时刻派生。
#[derive(Debug, Clone)]
pub(crate) struct SessionActivityCell {
    pub(crate) state: crate::ringing::views::SessionActivityState,
    pub(crate) turn_id: Option<String>,
    pub(crate) seq: u64,
    pub(crate) updated_at_ms: u64,
}

/// `session_id → SessionActivityCell` 共享映射（RootHandle 持有；spawn 装配
/// 经 `Arc` 克隆进 `ActivityEmit` 闭包，观测面读同一份）。
pub(crate) type ActivityCells = Arc<RwLock<HashMap<String, SessionActivityCell>>>;

/// `qaqh_core_vocab::ActivityState` → 线上 `SessionActivityState` 投影。
fn map_activity_state(state: qaqh_core_vocab::ActivityState) -> crate::ringing::views::SessionActivityState {
    match state {
        qaqh_core_vocab::ActivityState::Idle => crate::ringing::views::SessionActivityState::Idle,
        qaqh_core_vocab::ActivityState::Running => crate::ringing::views::SessionActivityState::Running,
        qaqh_core_vocab::ActivityState::WaitingUser => {
            crate::ringing::views::SessionActivityState::WaitingUser
        }
        qaqh_core_vocab::ActivityState::Cancelling => {
            crate::ringing::views::SessionActivityState::Cancelling
        }
    }
}

pub enum RootMsg {
    EnsureLoaded { session_id: String, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    SendRinging { session_id: String, env: RingingWorkerCommandEnvelope, reply: tokio::sync::oneshot::Sender<QaqhResult<()>> },
    SpawnSubagent { opts: SubagentSpawnRequest, reply: tokio::sync::oneshot::Sender<QaqhResult<SpawnedSubagentInfo>> },
    OnTurnTerminal(qaqh_agent_runtime::session_loop::TurnTerminalNotice),
    ReloadConfig { session_id: String, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    UnloadSessionTree { reply: tokio::sync::oneshot::Sender<()> },
    Shutdown,
}

// ── 冻结签名之外的支撑类型 ────────────────────────────────────────────────

/// 子代理 spawn 的自有请求 DTO（`SubagentSpawnOptions` 借用形态的消息化版本；
/// session id 由树内 Actor 分配，请求不携带）。
#[derive(Debug, Clone)]
pub struct SubagentSpawnRequest {
    pub parent_session_id: String,
    pub requested_name: String,
    pub tools: Vec<String>,
    /// 显式 provider+model 选择；`None` = 子会话行继承父会话行的选择。
    pub selection: Option<qaqh_types::ModelSelection>,
    /// 调用方显式指定的子会话工作区；`None` = 继承父工作区/默认工作根。
    pub workspace: Option<String>,
    pub ephemeral: bool,
    /// ADR-0014 切片G：真 fork——以父会话已完成回合前缀种子化子日志。
    pub fork: bool,
}

/// 活动快照的单会话条目：loop 句柄（活动/冻结/idle 判据的纯内存读源）。
#[derive(Clone)]
pub struct SessionActivityEntry {
    pub(crate) loop_: Arc<qaqh_agent_runtime::session_loop::SessionLoop>,
}

/// 每树活动快照：`sessions` 供无阻塞读；`tree` 是该树的串行化注册表句柄
/// （目录访客方法与 Actor 消息处理器共用同一把树锁——一树一锁，跨树零共享）。
#[derive(Clone)]
pub struct RootActivitySnapshot {
    pub(crate) sessions: HashMap<String, SessionActivityEntry>,
    pub(crate) tree: Arc<TreeRegistryLock>,
}

impl RootHandle {
    pub(crate) fn new(
        root_id: qaqh_core_vocab::SessionId,
        registry: Arc<TreeRegistryLock>,
    ) -> (Self, tokio::sync::mpsc::Receiver<RootMsg>) {
        let (tx, rx) = tokio::sync::mpsc::channel(ROOT_MSG_CAPACITY);
        let handle = Self {
            root_id,
            tx,
            activity: Arc::new(RwLock::new(RootActivitySnapshot {
                sessions: HashMap::new(),
                tree: registry,
            })),
            cells: Arc::new(RwLock::new(HashMap::new())),
        };
        (handle, rx)
    }

    /// 该树根会话 id。
    pub fn root_id(&self) -> &str {
        self.root_id.as_str()
    }

    /// D1-1 §2.2：事件发射单写口（亚微秒临界区，无 IO、无锁嵌套）。seq 为
    /// 该会话活动迁移的单调计数（首次发射即 ≥ 1），updated_at 取发射墙钟。
    pub(crate) fn note_activity(
        &self,
        session_id: &str,
        state: qaqh_core_vocab::ActivityState,
        turn_id: Option<&qaqh_core_vocab::TurnId>,
    ) {
        let mut cells = self.cells.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        let cell = cells.entry(session_id.to_string()).or_insert(SessionActivityCell {
            state: crate::ringing::views::SessionActivityState::Idle,
            turn_id: None,
            seq: 0,
            updated_at_ms: 0,
        });
        cell.seq += 1;
        cell.state = map_activity_state(state);
        cell.turn_id = turn_id.map(|turn| turn.as_str().to_string());
        cell.updated_at_ms = crate::registry::unix_ms().max(0) as u64;
    }

    /// 快照中已加载的会话 id（加载判定与活动观测共用）。
    pub(crate) fn loaded_sessions(&self) -> Vec<String> {
        self.activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .keys()
            .cloned()
            .collect()
    }

    /// 请求-回执统一桥：`block_on_host` 在 spawn_blocking / 裸线程上合法，
    /// 在 Tokio worker 上当场 panic（宁可炸在调用点也不钉死 worker）。
    fn request<T>(
        &self,
        build: impl FnOnce(tokio::sync::oneshot::Sender<T>) -> RootMsg,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        qaqh_workspace::async_rt::block_on_host(async move {
            self.tx
                .send(build(reply_tx))
                .await
                .map_err(|_| "root actor channel closed".to_string())?;
            reply_rx
                .await
                .map_err(|_| "root actor dropped the reply".to_string())
        })
    }

    /// 冷/热会话装载（`session.resume` / 冷命令 ensure-load 的消息形态）。
    pub(crate) fn ensure_loaded(&self, session_id: &str) -> Result<(), String> {
        self.request(|reply| RootMsg::EnsureLoaded {
            session_id: session_id.to_string(),
            reply,
        })
        .and_then(|outcome| outcome)
    }

    /// 可信命令投递（Ringing worker 命令信封）。
    pub(crate) fn send_ringing(
        &self,
        session_id: &str,
        env: &RingingWorkerCommandEnvelope,
    ) -> QaqhResult<()> {
        let env = env.clone();
        match self.request(|reply| RootMsg::SendRinging {
            session_id: session_id.to_string(),
            env,
            reply,
        }) {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    /// 子代理 spawn（身份分配在树内 Actor 里，与旧 host_impl 同序）。
    pub(crate) fn spawn_subagent(
        &self,
        opts: SubagentSpawnRequest,
    ) -> QaqhResult<SpawnedSubagentInfo> {
        match self.request(|reply| RootMsg::SpawnSubagent { opts, reply }) {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    /// 会话级配置重载（provider + 工具环境双换血）。
    pub(crate) fn reload_config(&self, session_id: &str) -> Result<(), String> {
        self.request(|reply| RootMsg::ReloadConfig {
            session_id: session_id.to_string(),
            reply,
        })
        .and_then(|outcome| outcome)
    }

    /// 卸载整棵根会话树（close + owner 引用释放）。带回执：调用方可以此
    /// 确认树已收干净（daemon 停机先于 exec 关停/owner checkpoint 的顺序闸）。
    pub(crate) fn unload_tree(&self) {
        let _ = self.request(|reply| RootMsg::UnloadSessionTree { reply });
    }

    /// 回合终态通知（fire-and-forget）。路由闭包可能跑在回合驱动的 async
    /// worker 上：绝不阻塞——满通道退化为 detached 任务兜底投递，终态不丢。
    pub(crate) fn notify_terminal(
        &self,
        notice: qaqh_agent_runtime::session_loop::TurnTerminalNotice,
    ) {
        match self.tx.try_send(RootMsg::OnTurnTerminal(notice)) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(notice)) => {
                let tx = self.tx.clone();
                qaqh_workspace::async_rt::runtime_handle().spawn(async move {
                    let _ = tx.try_send(notice);
                });
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                log::warn!(
                    "[root-actor] terminal notice dropped: tree {} actor channel closed",
                    self.root_id
                );
            }
        }
    }
}

/// Actor 主循环：逐条串行处理消息（每条在阻塞池上执行， Tokio worker 不被
/// 树内 DB IO 占死），每条处理后刷新活动快照。通道关闭（目录移除/停机）即退。
pub(crate) async fn run(
    handle: RootHandle,
    registry: Arc<TreeRegistryLock>,
    mut rx: tokio::sync::mpsc::Receiver<RootMsg>,
) {
    while let Some(msg) = rx.recv().await {
        let shutdown = matches!(msg, RootMsg::Shutdown);
        let reg = Arc::clone(&registry);
        let outcome = tokio::task::spawn_blocking(move || {
            let mut guard = reg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            process_root_msg(&mut guard, msg);
        })
        .await;
        if let Err(error) = outcome {
            log::warn!(
                "[root-actor] tree {} message handler failed: {error}",
                handle.root_id
            );
        }
        refresh_activity(&handle, &registry);
        if shutdown {
            break;
        }
    }
}

/// 单条消息的树内处理（在树锁内执行；回执在处理器内同步发出）。
fn process_root_msg(registry: &mut AgentRegistry, msg: RootMsg) {
    match msg {
        RootMsg::EnsureLoaded { session_id, reply } => {
            let outcome = registry.get_or_spawn(&session_id).map_err(|error| error.to_string());
            let _ = reply.send(outcome);
        }
        RootMsg::SendRinging { session_id, env, reply } => {
            let _ = reply.send(registry.send_ringing(&session_id, &env));
        }
        RootMsg::SpawnSubagent { opts, reply } => {
            let _ = reply.send(spawn_subagent_from_request(registry, &opts));
        }
        RootMsg::OnTurnTerminal(notice) => {
            registry.route_turn_terminal(notice);
        }
        RootMsg::ReloadConfig { session_id, reply } => {
            let env = RingingWorkerCommandEnvelope::new(
                &session_id,
                "reload-config",
                qaqh_ringing::RingingCommand::AgentReloadConfig,
            );
            let outcome = registry
                .send_ringing(&session_id, &env)
                .map(|_| ())
                .map_err(|error| error.to_string());
            let _ = reply.send(outcome);
        }
        RootMsg::UnloadSessionTree { reply } => {
            registry.unload_own_tree();
            let _ = reply.send(());
        }
        RootMsg::Shutdown => {
            registry.shutdown_tree();
        }
    }
}

/// SpawnSubagent 的树内执行体：身份分配 + 旧 spawn_subagent_v2 同序调用。
fn spawn_subagent_from_request(
    registry: &mut AgentRegistry,
    opts: &SubagentSpawnRequest,
) -> QaqhResult<SpawnedSubagentInfo> {
    // BUG-2026-09-13-24 + BETA-01：子代理先分配 canonical identity，目录名
    // 与 child_session_id 必须同源（与旧 host_impl::spawn_subagent 同序）。
    let session_id = registry.owners.allocate_session();
    if let Some(workspace) = opts.workspace.as_deref().filter(|w| !w.is_empty() && *w != ".") {
        log::info!("[root-actor] inherited workspace for seed={session_id}: {workspace}");
    }
    let spawned = registry.spawn_subagent_v2(
        &session_id,
        &opts.parent_session_id,
        &opts.requested_name,
        SubagentSpawnOptions {
            tools: &opts.tools,
            selection: opts.selection.as_ref(),
            workspace: opts.workspace.as_deref(),
            ephemeral: opts.ephemeral,
            fork: opts.fork,
        },
    )?;
    log::info!(
        "[root-actor] spawned subagent seed={session_id} path={} tools={}",
        spawned.child_agent_path,
        opts.tools.len()
    );
    Ok(spawned)
}

/// 活动快照刷新：读树状态（纯内存）→ 写快照（短写窗，无 IO）。锁序恒为
/// 树锁 → 快照写锁，且读方从不持快照锁取树锁——无嵌套反序。
pub(crate) fn refresh_activity(handle: &RootHandle, registry: &Arc<TreeRegistryLock>) {
    let sessions = {
        let guard = registry.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut sessions = HashMap::with_capacity(guard.instances.len());
        for (session_id, instance) in &guard.instances {
            sessions.insert(
                session_id.clone(),
                SessionActivityEntry {
                    loop_: Arc::clone(&instance.loop_),
                },
            );
        }
        sessions
    };
    {
        // D1-1 §2.2：回收已卸载会话的活动 cells（防长驻 daemon 泄漏）；
        // 其余槽位不重置（cells 是事件发射的单权威，不随快照重建清零）。
        let mut cells = handle.cells.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        cells.retain(|session_id, _| sessions.contains_key(session_id));
    }
    let snapshot = RootActivitySnapshot {
        sessions,
        tree: Arc::clone(registry),
    };
    *handle
        .activity
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
}
