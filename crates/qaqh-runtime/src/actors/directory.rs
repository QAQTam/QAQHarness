//! `RootDirectory`（v4.10 P5-3 §1.1 冻结签名逐字落地）。
//!
//! 目录是唯一装配权威：持有 owner 目录、跨树共享的 exec 会话管理器、显式
//! `TrustedFolderStore` 与会话工具宿主束；`roots` 是「根会话 id → RootHandle」
//! 的花名册（每根会话树一个 RootActor 任务 + 一把树内串行化锁）。
//!
//! 读面（activity / is_loaded / frozen / 运行态快照）从各树的 `RootActivitySnapshot`
//! 聚合——快照条目携带 loop 句柄，读是纯内存读，任何树被卡死都不影响别的树。
//! 命令面走冻结 `RootMsg`；目录访客（sweep / unload / 目录查询）与 Actor 共用
//! 同一把树锁——跨树零共享互斥锁。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use qaqh_ringing::{RingingCommand, RingingWorkerCommandEnvelope};

use crate::actors::root_actor::{self, RootHandle, SubagentSpawnRequest};
use crate::actors::TreeRegistryLock;
use crate::error::{QaqhError, QaqhResult};
use crate::registry::AgentRegistry;

// ── v4.10 P5-3 §1.1 冻结签名（逐字） ─────────────────────────────────────

pub struct RootDirectory {
    roots: RwLock<HashMap<qaqh_core_vocab::SessionId, RootHandle>>,
    pub(crate) owners: Arc<qaqh_session::owner::OwnerDirectory>,
    pub(crate) exec_sessions: Arc<qaqh_agent_runtime::ExecSessionManager>,
    pub(crate) trusted_folders: Arc<qaqh_workspace::TrustedFolderStore>,
    pub(crate) tool_hosts: Arc<crate::tool_hosts::SessionToolHosts>,
}

// ── 装配与树生命周期 ─────────────────────────────────────────────────────

impl RootDirectory {
    pub(crate) fn new(
        owners: Arc<qaqh_session::owner::OwnerDirectory>,
        exec_sessions: Arc<qaqh_agent_runtime::ExecSessionManager>,
        trusted_folders: Arc<qaqh_workspace::TrustedFolderStore>,
        tool_hosts: Arc<crate::tool_hosts::SessionToolHosts>,
    ) -> Self {
        Self {
            roots: RwLock::new(HashMap::new()),
            owners,
            exec_sessions,
            trusted_folders,
            tool_hosts,
        }
    }

    pub(crate) fn owners(&self) -> &Arc<qaqh_session::owner::OwnerDirectory> {
        &self.owners
    }

    pub(crate) fn exec_sessions(&self) -> &Arc<qaqh_agent_runtime::ExecSessionManager> {
        &self.exec_sessions
    }

    /// 当前在册根树（快照收集：先克隆句柄，再离开目录锁做后续动作）。
    pub(crate) fn all_trees(&self) -> Vec<(RootHandle, Arc<TreeRegistryLock>)> {
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots
            .values()
            .map(|handle| {
                let tree = handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .tree
                    .clone();
                (handle.clone(), tree)
            })
            .collect()
    }

    /// 已知根的快路径判定（免 DB 血缘走链）。
    fn has_tree(&self, root: &str) -> bool {
        let Ok(root_id) = qaqh_core_vocab::SessionId::new(root) else {
            return false;
        };
        self.roots
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(&root_id)
    }

    /// 沿 DB 血缘把 `session_id` 走到根（环防护）。已知根免走链。
    pub(crate) fn root_of(&self, session_id: &str) -> QaqhResult<String> {
        if self.has_tree(session_id) {
            return Ok(session_id.to_string());
        }
        let mut current = session_id.to_string();
        let mut seen = std::collections::HashSet::new();
        while seen.insert(current.clone()) {
            let parent = self
                .owners
                .session_parent(&current)
                .map_err(|error| QaqhError::message(format!("parent lookup for {current}: {error}")))?;
            match parent {
                Some(parent) => current = parent,
                None => return Ok(current),
            }
        }
        Err(QaqhError::message(format!(
            "session lineage cycle at {session_id}"
        )))
    }

    /// 取（必要时建）`root_session_id` 的树。建树在目录写锁内完成（构造
    /// 零 IO，无慢临界区）；Actor 任务在锁外起（refresh 需要句柄在册）。
    pub(crate) fn ensure_tree(self: &Arc<Self>, root_session_id: &str) -> QaqhResult<RootHandle> {
        let root_id = qaqh_core_vocab::SessionId::new(root_session_id)
            .map_err(|error| QaqhError::invalid(format!("root session id {root_session_id}: {error}")))?;
        let mut roots = self.roots.write().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(handle) = roots.get(&root_id) {
            return Ok(handle.clone());
        }
        let registry = Arc::new(TreeRegistryLock::new(AgentRegistry::new_for_tree(
            root_session_id.to_string(),
            Arc::clone(&self.owners),
            Arc::clone(&self.exec_sessions),
            Arc::clone(&self.trusted_folders),
            Some(Arc::clone(&self.tool_hosts)),
        )));
        registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_directory(Arc::clone(self));
        let (handle, rx) = RootHandle::new(root_id.clone(), Arc::clone(&registry));
        // ADR-0033：终态回传路由注入（loop 报告终态 → fork 调度 + 本树 Actor）。
        let router = build_terminal_router(Arc::clone(self), handle.clone());
        registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_terminal_router(Some(router));
        roots.insert(root_id, handle.clone());
        drop(roots);
        qaqh_workspace::async_rt::runtime_handle().spawn(root_actor::run(
            handle.clone(),
            Arc::clone(&registry),
            rx,
        ));
        root_actor::refresh_activity(&handle, &registry);
        log::info!("[root-directory] ensured root tree actor for {root_session_id}");
        Ok(handle)
    }

    /// `session_id` → 其根树句柄 + 树锁（不存在即建树）。
    fn handle_for(self: &Arc<Self>, session_id: &str) -> QaqhResult<(RootHandle, Arc<TreeRegistryLock>)> {
        let root = self.root_of(session_id)?;
        let handle = self.ensure_tree(&root)?;
        let tree = handle
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tree
            .clone();
        Ok((handle, tree))
    }

    /// 仅在树已在册时取句柄（不建树；用于忙判定等只读探测）。
    fn existing_tree_of(self: &Arc<Self>, session_id: &str) -> Option<(RootHandle, Arc<TreeRegistryLock>)> {
        let root = match self.root_of(session_id) {
            Ok(root) => root,
            Err(_) => return None,
        };
        let root_id = qaqh_core_vocab::SessionId::new(root).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handle = roots.get(&root_id)?.clone();
        drop(roots);
        let tree = handle
            .activity
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tree
            .clone();
        Some((handle, tree))
    }

    /// 目录访客：取树锁执行 `f`，返回后刷新该树活动快照（纯内存，无 IO 窗）。
    /// 同树访客与 Actor 消息串行；跨树各持各锁——L-01「跨 root 不互堵」的守恒点。
    pub(crate) fn with_tree<R>(
        self: &Arc<Self>,
        session_id: &str,
        f: impl FnOnce(&mut AgentRegistry) -> R,
    ) -> QaqhResult<R> {
        let (handle, tree) = self.handle_for(session_id)?;
        let result = f(&mut tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        root_actor::refresh_activity(&handle, &tree);
        Ok(result)
    }

    /// 只读访客（不刷快照；`f` 必须无副作用且无 IO）。
    pub(crate) fn with_tree_read<R>(
        self: &Arc<Self>,
        session_id: &str,
        f: impl FnOnce(&AgentRegistry) -> R,
    ) -> QaqhResult<R> {
        let (_, tree) = self.handle_for(session_id)?;
        let guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(f(&guard))
    }

    /// 测试/运维访客：按根 id 取树锁（L-01 反证测试用；不建树）。
    #[doc(hidden)]
    pub fn tree_registry(&self, root_session_id: &str) -> Option<Arc<TreeRegistryLock>> {
        let root_id = qaqh_core_vocab::SessionId::new(root_session_id).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots.get(&root_id).map(|handle| {
            handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tree
                .clone()
        })
    }

    /// D1-1 §2：按根 id 取树句柄（活动快照事件出口接线用；不建树）。
    pub(crate) fn tree_handle(&self, root_session_id: &str) -> Option<crate::actors::RootHandle> {
        let root_id = qaqh_core_vocab::SessionId::new(root_session_id).ok()?;
        let roots = self.roots.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        roots.get(&root_id).cloned()
    }

    // ── 命令面（冻结 RootMsg 的消息化入口） ──────────────────────────────

    /// 可信命令投递。冷会话/未知会话的判定与旧中央注册表逐字同序：
    /// SendMessage/Truncate 冷会话先装载；AgentReloadConfig/Cancel/Shutdown
    /// 未装载恒 Ok；其余未装载 not_found（未知会话不建树，防垃圾 id 泄漏）。
    pub(crate) fn send_ringing(
        self: &Arc<Self>,
        session_id: &str,
        env: &RingingWorkerCommandEnvelope,
    ) -> QaqhResult<()> {
        let root = self.root_of(session_id)?;
        if !self.has_tree(&root) {
            let cold_ok = matches!(
                &env.command,
                RingingCommand::ConversationSendMessage(_)
                    | RingingCommand::ConversationTruncate { .. }
                    | RingingCommand::AgentReloadConfig
                    | RingingCommand::ConversationCancel { .. }
                    | RingingCommand::SessionShutdown
            );
            if !cold_ok {
                let exists = self
                    .owners
                    .db()
                    .read_blocking({
                        let root = root.clone();
                        move |conn| qaqh_session::db::sessions::session_exists(conn, &root)
                    })
                    .map_err(|error| QaqhError::message(format!("session lookup: {error}")))?;
                if !exists {
                    return Err(QaqhError::not_found(format!(
                        "session {session_id} is not loaded"
                    )));
                }
            }
        }
        self.ensure_tree(&root)?
            .send_ringing(session_id, env)
    }

    /// 会话装载（resume / fork 后继 / goal 链头）。
    pub(crate) fn ensure_loaded(self: &Arc<Self>, session_id: &str) -> Result<(), String> {
        let root = self.root_of(session_id)?;
        self.ensure_tree(&root)
            .map_err(|error| error.to_string())?
            .ensure_loaded(session_id)
    }

    /// 子代理 spawn（身份分配在目标树 Actor 内，与旧 host_impl 同序）。
    pub(crate) fn spawn_subagent(
        self: &Arc<Self>,
        parent_session_id: &str,
        requested_name: &str,
        tools: &[String],
        selection: Option<&qaqh_types::ModelSelection>,
        workspace: Option<&str>,
        fork: bool,
    ) -> QaqhResult<crate::registry::SpawnedSubagentInfo> {
        let root = self.root_of(parent_session_id)?;
        self.ensure_tree(&root)?.spawn_subagent(SubagentSpawnRequest {
            parent_session_id: parent_session_id.to_string(),
            requested_name: requested_name.to_string(),
            tools: tools.to_vec(),
            selection: selection.cloned(),
            workspace: workspace
                .filter(|workspace| !workspace.is_empty() && *workspace != ".")
                .map(str::to_string),
            ephemeral: false,
            fork,
        })
    }

    /// 会话级配置重载（provider + 工具环境双换血）。
    pub(crate) fn reload_config(self: &Arc<Self>, session_id: &str) -> Result<(), String> {
        let root = self.root_of(session_id)?;
        self.ensure_tree(&root)
            .map_err(|error| error.to_string())?
            .reload_config(session_id)
    }

    /// 卸载以 `root_session_id` 为根的整棵树（P5-3 冻结 `UnloadSessionTree`
    /// 的目录入口；P5-4 暂停-恢复/会话外投影接线时消费，本切片暂无调用方）。
    #[allow(dead_code)]
    pub(crate) fn unload_tree_of(self: &Arc<Self>, root_session_id: &str) -> QaqhResult<()> {
        let root = self.root_of(root_session_id)?;
        self.ensure_tree(&root)?.unload_tree();
        Ok(())
    }

    /// 广播同一条 Ringing 命令给全部已加载会话（不触发 spawn）。
    pub(crate) fn broadcast_ringing(self: &Arc<Self>, command: &RingingCommand) -> Vec<String> {
        let mut failed = Vec::new();
        for (handle, _) in self.all_trees() {
            for session_id in handle.loaded_sessions() {
                let env = RingingWorkerCommandEnvelope::new(
                    &session_id,
                    crate::registry::broadcast_command_id(),
                    command.clone(),
                );
                if let Err(error) = self.send_ringing(&session_id, &env) {
                    failed.push(format!("{session_id}: {error}"));
                }
            }
        }
        failed
    }

    // ── 无阻塞读面（快照聚合，任何树卡死不影响别的树） ────────────────────

    /// 只读活动快照（/activity 观测端点语义）：逐会话活动状态。
    /// 读**快照**（handle.activity RwLock）而非树锁——快照条目携带 loop 句柄，
    /// 状态读是 loop 上的纯内存读：任何树的树锁被挂起都钉不住观测面（L-01）。
    pub(crate) fn activities(&self) -> Vec<crate::ringing::views::SessionActivity> {
        let now = crate::registry::unix_ms().max(0) as u64;
        let mut out = Vec::new();
        for (handle, _) in self.all_trees() {
            let snapshot = handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let cells = handle
                .cells
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (session_id, entry) in &snapshot.sessions {
                if let Some(cell) = cells.get(session_id) {
                    // D1-1 §2.2：cells 单权威——事件发射驱动的 (state, turn_id,
                    // seq, updated_at)，非查询时刻派生。
                    out.push(crate::ringing::views::SessionActivity {
                        session_id: session_id.clone(),
                        state: cell.state.clone(),
                        turn_id: cell.turn_id.clone(),
                        seq: cell.seq,
                        updated_at: cell.updated_at_ms,
                    });
                    continue;
                }
                // 回退：未发射过的已加载会话按实时派生（仅为「未开回合」初态
                // 服务，seq=0）；首条 EmitActivity 到达后由 cells 单权威接管。
                let loop_ = &entry.loop_;
                let state = if loop_.waiting_user() {
                    crate::ringing::views::SessionActivityState::WaitingUser
                } else {
                    match loop_.activity_state() {
                        qaqh_core_vocab::ActivityState::Running => {
                            crate::ringing::views::SessionActivityState::Running
                        }
                        qaqh_core_vocab::ActivityState::WaitingUser => {
                            crate::ringing::views::SessionActivityState::WaitingUser
                        }
                        qaqh_core_vocab::ActivityState::Cancelling => {
                            crate::ringing::views::SessionActivityState::Cancelling
                        }
                        _ => crate::ringing::views::SessionActivityState::Idle,
                    }
                };
                out.push(crate::ringing::views::SessionActivity {
                    session_id: session_id.clone(),
                    state,
                    turn_id: loop_.active_turn(),
                    seq: 0,
                    updated_at: now,
                });
            }
        }
        out
    }

    /// 单会话活动（`session.meta` 运行期字段）。
    pub(crate) fn activity(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Option<crate::ringing::views::SessionActivity> {
        self.activities()
            .into_iter()
            .find(|activity| activity.session_id == session_id)
    }

    /// 运行态值快照（L-01.2 同口径：零 IO，供调用方在锁外做 DB 读写）。
    pub(crate) fn run_state_snapshot(
        &self,
    ) -> HashMap<String, crate::ringing::views::SessionActivityState> {
        self.activities()
            .into_iter()
            .map(|activity| (activity.session_id, activity.state))
            .collect()
    }

    /// 实例在册判定（花名册 residency 诚实化：ADR-0033 Loaded 含子会话）。
    pub(crate) fn is_loaded(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .contains_key(session_id)
            })
    }

    /// v4.9 首回合工具面冻结状态（spec §2：与 `SessionLoop::is_tool_surface_frozen`
    /// 同源——快照条目携带 loop 句柄，读 loop 的冻结闸位，纯内存亚毫秒）。
    pub(crate) fn is_tool_surface_frozen(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .get(session_id)
                    .is_some_and(|entry| entry.loop_.is_tool_surface_frozen())
            })
    }

    /// 是否存在活跃工作（lifecycle takeover 闸）。
    pub(crate) fn has_active_work(&self) -> bool {
        self.activities().iter().any(|activity| {
            matches!(
                activity.state,
                crate::ringing::views::SessionActivityState::Running
                    | crate::ringing::views::SessionActivityState::WaitingUser
                    | crate::ringing::views::SessionActivityState::Cancelling
            )
        })
    }

    /// 跨树忙判定（goal 扫描的跨树链头闸）：活动状态非 Idle 或有排队输入。
    pub(crate) fn session_is_busy(self: &Arc<Self>, session_id: &str) -> bool {
        self.existing_tree_of(session_id)
            .is_some_and(|(handle, _)| {
                handle
                    .activity
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .sessions
                    .get(session_id)
                    .is_some_and(|entry| {
                        entry.loop_.activity_state() != qaqh_core_vocab::ActivityState::Idle
                            || entry.loop_.pending_inputs() > 0
                    })
            })
    }

    /// daemon 诊断内存 gauge（逐树聚合；树锁内纯内存，无 IO）。
    pub(crate) fn memory_components(&self) -> Vec<qaqh_memwatch::ComponentMemory> {
        let mut merged: Vec<qaqh_memwatch::ComponentMemory> = Vec::new();
        for (_, tree) in self.all_trees() {
            let components = tree
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .memory_components();
            if merged.is_empty() {
                merged = components;
                continue;
            }
            for (slot, component) in merged.iter_mut().zip(components) {
                slot.item_count += component.item_count;
                slot.payload_bytes = match (slot.payload_bytes, component.payload_bytes) {
                    (Some(a), Some(b)) => Some(a.saturating_add(b)),
                    (a, b) => a.or(b),
                };
                slot.heap_estimate_bytes =
                    match (slot.heap_estimate_bytes, component.heap_estimate_bytes) {
                        (Some(a), Some(b)) => Some(a.saturating_add(b)),
                        (a, b) => a.or(b),
                    };
            }
        }
        merged
    }
}

/// 终态路由闭包：fork 延时调度先行（只看 DB 封箱事实），随后终态投递给本树
/// Actor（OnTurnTerminal 消息内完成 goal 记账与 inter-agent 回传）。
fn build_terminal_router(
    directory: Arc<RootDirectory>,
    handle: RootHandle,
) -> qaqh_agent_runtime::session_loop::TurnTerminalPort {
    Arc::new(move |notice| {
        crate::handoff_fork_schedule::schedule_after_terminal(&directory, &notice.session_id);
        handle.notify_terminal(notice);
    })
}
