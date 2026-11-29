//! `RootDirectory` 的扫描编排与停机收口（v4.10 P5-3 自 directory.rs 拆出，
//! 门禁：actors/*.rs 每文件非测试 < 600 行）。
//!
//! 全库扫描（goal / handoff fork / idle unload）在目录层只跑**一次**，再按
//! 会话根路由到目标树访客执行——跨树忙判定经活动快照读，绝不把别的树的
//! 会话 spawn 进当前树。

use std::sync::Arc;

use qaqh_ringing::{RingingCommand, RingingWorkerCommandEnvelope};

use crate::actors::directory::RootDirectory;
use crate::actors::root_actor::RootMsg;
use crate::error::QaqhResult;

impl RootDirectory {
    // ── 树内配置钩子与树级收口 ────────────────────────────────────────────

    /// Test/ops hook：子代理树深度上限（逐树设置；树锁内纯内存）。
    #[doc(hidden)]
    pub fn set_max_depth(&self, max_depth: usize) {
        for (_, tree) in self.all_trees() {
            tree.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_max_depth(max_depth);
        }
    }

    /// Test/ops hook：inter-agent 消息安全阀上限（逐树设置）。
    #[doc(hidden)]
    pub fn set_message_quota_limits(&self, in_flight_per_pair: u64, outbound_per_sender: u64) {
        for (_, tree) in self.all_trees() {
            tree.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_message_quota_limits(in_flight_per_pair, outbound_per_sender);
        }
    }

    /// 目标会话所在树的全部 loop 句柄（close/delete 的 abandon/shutdown 用）。
    /// 树锁内克隆句柄即放锁，调用方在锁外 await。
    pub(crate) fn loops_for_tree(
        self: &Arc<Self>,
        session_id: &str,
    ) -> QaqhResult<Vec<Arc<qaqh_agent_runtime::session_loop::SessionLoop>>> {
        self.with_tree_read(session_id, |registry| registry.loops_for_tree(session_id))
    }

    /// close 指定会话及其树内子代（close_session / delete_session 收口）。
    pub(crate) fn close_tree_of(self: &Arc<Self>, session_id: &str) -> QaqhResult<()> {
        self.with_tree(session_id, |registry| {
            registry.close(session_id);
        })
    }

    // ── 扫描编排（全库扫描一次，路由到目标树执行） ────────────────────────

    /// ADR-0015：goal 周期扫描（Active goal 跨 idle 卸载/重启存活）。
    pub(crate) fn sweep_active_goals(self: &Arc<Self>) -> Vec<String> {
        let active = self
            .owners
            .db()
            .read_blocking(|conn| qaqh_session::db::goals::active_goals(conn))
            .unwrap_or_else(|error| {
                log::warn!("[goal] active goal scan failed: {error}");
                Vec::new()
            });
        let mut continued = Vec::new();
        for goal in active {
            let Ok(root) = self.root_of(&goal.session_id) else {
                continue;
            };
            let Ok(handle) = self.ensure_tree(&root) else {
                continue;
            };
            let tree = handle
                .activity
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tree
                .clone();
            let ids = tree
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .sweep_active_goals(std::slice::from_ref(&goal));
            continued.extend(ids);
        }
        continued
    }

    /// ADR-0016 切片 3：handoff fork 兜底扫描（封箱超窗且链头未前进的链）。
    pub(crate) fn sweep_handoff_forks(self: &Arc<Self>) -> Vec<String> {
        let now = crate::registry::handoff_fork::now_unix_ms();
        let due = self
            .owners
            .db()
            .read_blocking(|conn| {
                Ok::<_, qaqh_session::db::DbError>(
                    qaqh_session::db::handoff::sealed_handoff_sessions(conn)?
                        .into_iter()
                        .filter(|(_, sealed_at_ms)| {
                            sealed_at_ms + qaqh_agent_runtime::handoff::FORK_DELAY_MS as i64 <= now
                        })
                        .map(|(session_id, _)| session_id)
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_else(|error| {
                log::warn!("[handoff-fork] sealed scan failed: {error}");
                Vec::new()
            });
        let mut forked = Vec::new();
        for sealed in due {
            match self.fork_handoff_successor(&sealed) {
                Ok(Some(successor)) => {
                    log::info!("[handoff-fork] sweep forked {sealed} → {successor}");
                    forked.push(successor);
                }
                Ok(None) => {}
                Err(error) => log::warn!("[handoff-fork] sweep fork for {sealed} failed: {error}"),
            }
        }
        forked
    }

    /// ADR-0016 切片 1：把封箱会话 fork 出后继并投递交接文档（目录编排形态：
    /// 后继是新根 → 建新树 Actor → EnsureLoaded 装载 → SendRinging 投递文档；
    /// 建行/血缘/幂等闸与回滚语义与旧 registry 版逐字一致）。
    pub(crate) fn fork_handoff_successor(
        self: &Arc<Self>,
        sealed_session_id: &str,
    ) -> Result<Option<String>, String> {
        let Some(snapshot) = crate::registry::handoff_fork::fork_snapshot(&self.owners, sealed_session_id)?
        else {
            return Ok(None);
        };
        let successor_id = format!("ses_{}", crate::generate_ulid());
        let title = crate::registry::handoff_fork::successor_title(
            &snapshot.work_summary,
            &snapshot.doc,
        );
        // D1-1 子代理止血（ADR-0053 §2.3）：封箱会话有父（子代理 handoff）时,
        // 后继保持原 parent_session_id——防叛逃为顶层 Main 会话逃逸沙箱并
        // 污染顶层会话列表;主代理 handoff（父 None）维持新根树语义不变。
        let sealed_parent = self
            .owners
            .session_parent(&snapshot.sealed)
            .map_err(|error| error.to_string())?;
        let row = qaqh_session::db::sessions::NewSession {
            session_id: successor_id.clone(),
            parent_session_id: sealed_parent,
            title,
            // 内核 fork 是机器命名：`auto` 保住 B 的自动重命名权（ADR-0016 §决策 2）。
            title_source: Some("auto".to_string()),
            cwd: snapshot.cwd.clone(),
            model: snapshot
                .model_selection
                .as_ref()
                .map(|selection| selection.model_id.clone()),
            tool_mode: snapshot.tool_mode.clone(),
            model_selection: snapshot.model_selection.clone(),
            custom_tools: snapshot.custom_tools.clone(),
            frozen_annotation: None,
            ephemeral: false,
        };
        let created = self
            .owners
            .db()
            .write_blocking({
                let from_session = snapshot.sealed.clone();
                let chain_root = snapshot.root.clone();
                move |conn| {
                    qaqh_session::db::handoff::create_handoff_successor(conn, &row, &from_session, &chain_root)
                }
            })
            .map_err(|error| error.to_string())?;
        if !created {
            // 链头已前进（定时任务与 sweep 撞车，或用户已在后继上续推）。
            return Ok(None);
        }
        // 装载后继；起不来就删行回滚——链头退回封箱会话，sweep 稍后重试。
        if let Err(error) = self.ensure_loaded(&successor_id) {
            let rolled_back = self
                .owners
                .db()
                .write_blocking({
                    let successor = successor_id.clone();
                    move |conn| {
                        qaqh_session::db::sessions::delete_session_tree(conn, &successor)?;
                        Ok::<_, qaqh_session::db::DbError>(())
                    }
                })
                .is_ok();
            return Err(format!(
                "handoff fork spawn failed for {successor_id} (row rolled back: {rolled_back}): {error}"
            ));
        }
        // 文档先行（goal 续跑只能排队跟在交接文档之后）。以 user 形态投递
        // （BUG-2026-11-15-03：as_system 投递在协议侧 messages 非空闸前倒下）。
        let input = qaqh_ringing::ConversationSendMessage {
            text: snapshot.doc,
            images: vec![],
            attachments: None,
            message_id: Some(format!("handoff-doc:{}:{}", snapshot.sealed, snapshot.turn_id)),
            input_purpose: qaqh_ringing::InputPurpose::TriggerTurn,
            as_system: false,
            inter_agent: None,
            subagent_terminal: None,
            widget_context: None,
        };
        let env = RingingWorkerCommandEnvelope::new(
            &successor_id,
            format!("handoff-doc-deliver:{}", snapshot.turn_id),
            RingingCommand::ConversationSendMessage(input),
        );
        if let Err(error) = self.send_ringing(&successor_id, &env) {
            log::error!(
                "[handoff-fork] doc delivery to {successor_id} failed (chain live, session awaits manual continue): {error}"
            );
        }
        // 权威广播：链根（封箱线）与后继线各一条（V3 事件自带 session_id）。
        let sealed_session_id = qaqh_core_vocab::SessionId::new(snapshot.sealed.clone())
            .map_err(|error| format!("sealed session id: {error}"))?;
        let successor_session_id = qaqh_core_vocab::SessionId::new(successor_id.clone())
            .map_err(|error| format!("successor id: {error}"))?;
        let turn_id = qaqh_core_vocab::TurnId::new(snapshot.turn_id.clone())
            .map_err(|error| format!("sealing turn id: {error}"))?;
        let summary = qaqh_core_vocab::ContentRef::Inline {
            text: snapshot.work_summary,
        };
        let at_ms = crate::registry::handoff_fork::now_unix_ms().max(0) as u64;
        let make_event = |session_id: &qaqh_core_vocab::SessionId| qaqh_ringing_v3::SessionEvent::HandoffSealed {
            session_id: session_id.clone(),
            sealed_session_id: sealed_session_id.clone(),
            successor_session_id: successor_session_id.clone(),
            turn_id: turn_id.clone(),
            summary: summary.clone(),
            at_ms,
        };
        self.owners
            .get_or_create(&snapshot.sealed)
            .publish(make_event(&sealed_session_id));
        self.owners
            .get_or_create(&successor_id)
            .publish(make_event(&successor_session_id));
        log::info!(
            "[handoff-fork] {} forked successor {} (chain root {})",
            snapshot.sealed,
            successor_id,
            snapshot.root
        );
        Ok(Some(successor_id))
    }

    /// E：idle-unload（逐树访客；树锁内读活 loop idle 状态并 close +
    /// take_session，与旧中央版逐字同语义）。
    pub(crate) fn unload_idle_sessions(&self, idle_secs: u64) -> Vec<String> {
        let mut unloaded = Vec::new();
        for (_, tree) in self.all_trees() {
            let mut guard = tree.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            unloaded.extend(guard.unload_idle_sessions(idle_secs));
        }
        unloaded
    }

    /// daemon 关停：先逐树 UnloadSessionTree（回执 = 树已收干净），再置
    /// shutting_down 收尾 Actor；最后 exec 关停 + owner checkpoint（顺序与
    /// 旧 `AgentRegistry::shutdown_all` 一致）。
    pub(crate) fn shutdown_all(&self) {
        for (handle, _) in self.all_trees() {
            handle.unload_tree();
            let _ = handle.tx.try_send(RootMsg::Shutdown);
        }
        self.exec_sessions.shutdown();
        // v4.5.1 任务3：正常停机收口路径执行一次 `checkpoint_truncate`，封顶
        // 截断 `-wal`（失败由 OwnerDirectory 响亮记日志，不阻断停机）。
        self.owners.shutdown_checkpoint();
    }
}

