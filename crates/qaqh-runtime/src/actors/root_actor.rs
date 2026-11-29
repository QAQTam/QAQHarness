//! RootActor 与 RootHandle（v4.10 P5-3 冻结签名逐字落地）。
//!
//! `RootHandle` 是树的外部句柄：`tx` 投递 [`RootMsg`]，`activity` 提供纯内存
//! 活动快照（`session.activity` / `is_loaded` / `is_tool_surface_frozen` 的
//! 无阻塞亚毫秒读——快照条目携带该树的 loop 句柄，状态读是 loop 上的纯内存
//! 读，既不阻塞在 Actor 消息上，也没有跨消息的陈旧窗口）。
//!
//! 请求-回执是**原生 async**（v4.12 P6-3）：调用方直接 `.await`
//! [`RootHandle::request`]，进程内不再有同步→异步桥。树锁仍由 Actor 独占，
//! 需要异步收尾的命令（`Truncate`）在锁外完成。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::actors::command::InternalSessionCommand;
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
    pub(crate) state: qaqh_core_vocab::ActivityState,
    pub(crate) turn_id: Option<String>,
    pub(crate) seq: u64,
    pub(crate) updated_at_ms: u64,
}

/// `session_id → SessionActivityCell` 共享映射（RootHandle 持有；spawn 装配
/// 经 `Arc` 克隆进 `ActivityEmit` 闭包，观测面读同一份）。
pub(crate) type ActivityCells = Arc<RwLock<HashMap<String, SessionActivityCell>>>;

/// `qaqh_core_vocab::ActivityState` → 线上 `SessionActivityState` 投影。
fn map_activity_state(state: qaqh_core_vocab::ActivityState) -> qaqh_core_vocab::ActivityState {
    match state {
        qaqh_core_vocab::ActivityState::Idle => qaqh_core_vocab::ActivityState::Idle,
        qaqh_core_vocab::ActivityState::Running => qaqh_core_vocab::ActivityState::Running,
        qaqh_core_vocab::ActivityState::WaitingUser => {
            qaqh_core_vocab::ActivityState::WaitingUser
        }
        qaqh_core_vocab::ActivityState::Cancelling => {
            qaqh_core_vocab::ActivityState::Cancelling
        }
    }
}

pub enum RootMsg {
    EnsureLoaded { session_id: String, reply: tokio::sync::oneshot::Sender<Result<(), String>> },
    Dispatch { session_id: String, command: InternalSessionCommand, reply: tokio::sync::oneshot::Sender<QaqhResult<()>> },
    SpawnSubagent { opts: SubagentSpawnRequest, reply: tokio::sync::oneshot::Sender<QaqhResult<SpawnedSubagentInfo>> },
    OnTurnTerminal(qaqh_agent_runtime::session_loop::TurnTerminalNotice),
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
            state: qaqh_core_vocab::ActivityState::Idle,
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

    /// 请求-回执统一桥：投递消息并等待回执，全程在宿主 runtime 上。
    async fn request<T>(
        &self,
        build: impl FnOnce(tokio::sync::oneshot::Sender<T>) -> RootMsg,
    ) -> Result<T, String> {
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| "root actor channel closed".to_string())?;
        reply_rx
            .await
            .map_err(|_| "root actor dropped the reply".to_string())
    }

    /// 冷/热会话装载（`session.resume` / 冷命令 ensure-load 的消息形态）。
    pub(crate) async fn ensure_loaded(&self, session_id: &str) -> Result<(), String> {
        self.request(|reply| RootMsg::EnsureLoaded {
            session_id: session_id.to_string(),
            reply,
        })
        .await
        .and_then(|outcome| outcome)
    }

    /// 内部会话命令投递（`InternalSessionCommand`）。
    pub(crate) async fn dispatch(
        &self,
        session_id: &str,
        command: InternalSessionCommand,
    ) -> QaqhResult<()> {
        match self.request(|reply| RootMsg::Dispatch {
            session_id: session_id.to_string(),
            command,
            reply,
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    /// 子代理 spawn（身份分配在树内 Actor 里，与旧 host_impl 同序）。
    pub(crate) async fn spawn_subagent(
        &self,
        opts: SubagentSpawnRequest,
    ) -> QaqhResult<SpawnedSubagentInfo> {
        match self.request(|reply| RootMsg::SpawnSubagent { opts, reply }).await {
            Ok(outcome) => outcome,
            Err(error) => Err(QaqhError::message(error)),
        }
    }

    /// 卸载整棵根会话树（close + owner 引用释放）。带回执：调用方可以此
    /// 确认树已收干净（daemon 停机先于 exec 关停/owner checkpoint 的顺序闸）。
    pub(crate) async fn unload_tree(&self) {
        let _ = self.request(|reply| RootMsg::UnloadSessionTree { reply }).await;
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
                tokio::spawn(async move {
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
        match msg {
            // v4.12 P6-3 §2.1：撤回的落库写在 owner 泵上异步执行。这里只让
            // 锁内做完资格校验与冷装载，**先释放树锁**再 await 截断本身——
            // 树锁绝不跨 `.await`。
            RootMsg::Dispatch {
                session_id,
                command: InternalSessionCommand::Truncate { turn_id },
                reply,
            } => {
                let reg = Arc::clone(&registry);
                let prepared = tokio::task::spawn_blocking(move || {
                    let mut guard = reg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.dispatch(&session_id, &InternalSessionCommand::Truncate { turn_id })
                })
                .await;
                let outcome = match prepared {
                    Ok(Ok(Some(write))) => write
                        .loop_
                        .truncate_turn(&write.turn_id)
                        .await
                        .map_err(crate::registry::map_truncate_error),
                    Ok(Ok(None)) => Err(QaqhError::message(
                        "truncate completed inside the tree lock",
                    )),
                    Ok(Err(error)) => Err(error),
                    Err(error) => Err(QaqhError::context("conversation.truncate", error)),
                };
                let _ = reply.send(outcome);
            }
            other => {
                let reg = Arc::clone(&registry);
                let outcome = tokio::task::spawn_blocking(move || {
                    let mut guard = reg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    process_root_msg(&mut guard, other);
                })
                .await;
                if let Err(error) = outcome {
                    log::warn!(
                        "[root-actor] tree {} message handler failed: {error}",
                        handle.root_id
                    );
                }
            }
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
        RootMsg::Dispatch { session_id, command, reply } => {
            let _ = reply.send(match registry.dispatch(&session_id, &command) {
                Ok(None) => Ok(()),
                // `Truncate` 由 `run` 在树锁外拦截；同步面拿到延后写说明命令
                // 前提被破坏，明说而不是静默当成成功。
                Ok(Some(_)) => Err(QaqhError::message(
                    "truncate must be awaited outside the tree lock",
                )),
                Err(error) => Err(error),
            });
        }
        RootMsg::SpawnSubagent { opts, reply } => {
            let _ = reply.send(spawn_subagent_from_request(registry, &opts));
        }
        RootMsg::OnTurnTerminal(notice) => {
            registry.route_turn_terminal(notice);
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
