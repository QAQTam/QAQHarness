//! `AgentRegistry::lifecycle` —— 只借用父模块（`super`）的既有定义与状态，
//! 不在这里新增字段。

use super::*;

impl AgentRegistry {
    pub(crate) fn forget_sessions(&mut self, ids: &[String]) {
        for id in ids {
            self.agent_catalog.remove(id);
            self.residency.remove(id);
            self.outbound_attempts.remove(id);
            self.quota_ledgers.remove(id);
        }
    }

    /// 当前已加载会话的实时工具目录；未加载即失败，由服务面先 resume。
    pub fn tool_catalog(
        &self,
        session_id: &str,
        mode: qaqh_core_vocab::ToolMode,
        capabilities: &qaqh_types::ModelCapabilities,
    ) -> Result<qaqh_core_vocab::ToolCatalog, String> {
        self.instances
            .get(session_id)
            .map(|instance| {
                Ok(instance.loop_.tool_catalog(mode, capabilities))
            })
            .unwrap_or_else(|| Err(format!("session {session_id} is not loaded")))
    }

    pub(crate) fn loops_for_tree(
        &self,
        root: &str,
    ) -> Vec<Arc<qaqh_agent_runtime::session_loop::SessionLoop>> {
        self.supervisor
            .descendants_postorder(root)
            .into_iter()
            .chain(std::iter::once(root.to_string()))
            .filter_map(|id| {
                self.instances
                    .get(&id)
                    .map(|instance| Arc::clone(&instance.loop_))
            })
            .collect()
    }

    pub fn close(&mut self, session_id: &str) {
        let descendants = self.supervisor.descendants_postorder(session_id);
        for child in descendants {
            self.finish_for_unload(&child);
            self.supervisor.unlink(&child);
        }

        self.finish_for_unload(session_id);
        self.supervisor.unlink(session_id);
    }

    /// v4.10 P5-3：UnloadSessionTree 的树内执行体——close 本树根 + 全部子代
    /// 并同步摘掉 owner 目录引用（与 idle 卸载的引用释放同律；业务行与
    /// SQLite 权威不动）。
    pub(crate) fn unload_own_tree(&mut self) {
        if self.root.is_empty() {
            // 独立注册表（单测）无树可卸。
            return;
        }
        let root = self.root.clone();
        let descendants = self.supervisor.descendants_postorder(&root);
        self.close(&root);
        for id in descendants.iter().chain(std::iter::once(&root)) {
            self.owners.take_session(id);
        }
    }

    /// Detach the loop and request cancellation; its turn settles through the owner.
    pub(super) fn finish_for_unload(&mut self, session_id: &str) {
        self.set_agent_residency(session_id, ListedAgentResidency::Unloaded);
        if let Some(instance) = self.instances.remove(session_id) {
            instance.shutdown();
        }
    }

    /// T-1-4：把父会话的取消传播到它派生的全部子 seed（递归覆盖孙代）。
    ///
    /// 直接取消子循环的活动回合，由循环结算工具、交互和回合状态。
    ///
    /// 只对**已在册**的子实例投递命令——绝不 `get_or_spawn`：已取消/已退出
    /// 的子代理不得因为一次取消传播而被重新拉起。
    pub(super) fn cancel_subagent_children(&mut self, parent: &str) {
        let children = self.children_of(parent);
        for child in children {
            let delivered = self
                .instances
                .get(&child)
                .is_some_and(|instance| instance.loop_.cancel_turn(None));
            log::info!(
                "[subagent] parent cancel {parent} propagated to child {child} (delivered={delivered})"
            );
            // 子循环自身分派取消时不经过 registry，孙代在此逐层传播。
            self.cancel_subagent_children(&child);
        }
    }

    /// E: idle-unload loops whose last turn activity is older than `idle_secs`.
    /// The idle clock comes from the loop itself (last turn start/finish);
    /// only a settled (idle) session may go. The close path is the regular
    /// graceful shutdown (cancel + abandon), so the next input resumes from
    /// SQLite via a fresh loop. Returns the seeds that were unloaded.
    pub fn unload_idle_sessions(&mut self, idle_secs: u64) -> Vec<String> {
        if self.shutting_down || idle_secs == 0 {
            return Vec::new();
        }
        let unloadable: Vec<String> = self
            .instances
            .iter()
            .filter_map(|(session_id, instance)| {
                let loop_ = &instance.loop_;
                if !(loop_.activity_state() == qaqh_core_vocab::ActivityState::Idle
                    && loop_.idle_secs() >= idle_secs)
                {
                    return None;
                }
                // D1-1 子代理止血（ADR-0053 §2.3）：父会话存在任一非 Idle /
                // 在飞子代时跳过本轮空闲卸载——close 的 postorder 连坐会
                // abandon() 仍在运行的子代理（旧 parent-owned 树上这是强杀
                // 在飞任务）。
                let busy_child = self
                    .supervisor
                    .descendants_postorder(session_id)
                    .into_iter()
                    .any(|child| {
                        self.instances.get(&child).is_some_and(|instance| {
                            instance.loop_.activity_state()
                                != qaqh_core_vocab::ActivityState::Idle
                                || instance.loop_.turn_inflight()
                        })
                    });
                (!busy_child).then(|| session_id.clone())
            })
            .collect();
        let mut unloaded = Vec::new();
        for session_id in unloadable {
            let idle = self
                .instances
                .get(&session_id)
                .map(|instance| instance.loop_.idle_secs())
                .unwrap_or(0);
            log::info!("[registry] idle unload seed={session_id} idle={idle}s");
            // P2-0 补漏：`unloadable` 快照只含自身达到闲置阈值的会话，而
            // `close` 会把忙父会话顺带卸载的全部子代一并 finish+unlink。
            // 血缘快照必须在 `close` 摘除父子链接之前取。
            let descendants = self.supervisor.descendants_postorder(&session_id);
            self.close(&session_id);
            // MUST 铁闸 3 / P1-2 验收「`unload_idle_sessions` 后任务句柄立即 drop
            // 回收」+ P2-0 子代补漏：close 已释放 loop/hooks 对 owner 的 Arc
            // 引用，这里对根与每个被顺带卸载的子代同步摘掉 `OwnerDirectory`
            // 里的最后一条目录引用——语句末的 Arc drop 即 `SessionOwner::drop`
            // → `pump_task.abort()`，泵任务与 ReplayRing 当场回收（业务行与
            // SQLite 权威不动）。子代被顺带卸载时自身不会进入 seed 快照，
            // 其 owner 泄漏到 daemon 退出才是本补漏要歼灭的病灶。
            for child in descendants.iter().chain(std::iter::once(&session_id)) {
                self.owners.take_session(child);
            }
            unloaded.push(session_id);
        }
        unloaded
    }

    /// v4.10 P5-3：树级停机收口（RootDirectory::shutdown_all 对每棵树调用）。
    /// 原 `shutdown_all` 的 exec 管理器关停与 owner checkpoint 上移到目录层
    /// 一次性执行；本方法只收本树的 loop 与宿主束引用环。
    pub fn shutdown_tree(&mut self) {
        self.shutting_down = true;
        // Unload descendants before their parent loops.
        let mut roots: Vec<String> = self
            .instances
            .keys()
            .filter(|session_id| {
                self.supervisor
                    .parent_of(session_id)
                    .is_none_or(|parent| !self.instances.contains_key(&parent))
            })
            .cloned()
            .collect();
        roots.sort();
        for session_id in roots {
            self.close(&session_id);
        }
        // 断开 AgentRegistry -> SessionToolHosts -> QaqhService 强引用环，
        // 确保服务停机后 OwnerDirectory 与 QaqhService 可被完整析构。
        self.tool_hosts = None;
    }

    /// ADR-0014：回合终态路由——子会话的 inter-agent 触发回合终态时，向父
    /// 会话发 canonical 回传消息。mailbox 持久：父 idle 开新回合、忙则入队
    /// 回合边界合流、冷则先加载。不需要重试线程。
    pub fn route_turn_terminal(
        &mut self,
        notice: qaqh_agent_runtime::session_loop::TurnTerminalNotice,
    ) {
        use qaqh_ringing::ConversationSendMessage;
        use qaqh_core_vocab::TurnTerminal;
        use qaqh_ringing::command_values::{
            InterAgentEnvelope, SubagentTerminalKind, SubagentTerminalNotification,
        };
        use qaqh_ringing::command_values::{InputPurpose, InterAgentDelivery};

        // ADR-0015：goal 记账/续跑先于 inter-agent 判定——用户触发的回合也要记账。
        self.route_goal_terminal(&notice);

        let Some(trigger) = notice.trigger else {
            return;
        };
        let Ok(Some(parent)) = self.owners.session_parent(&notice.session_id) else {
            return;
        };
        let Some(child) = self.agent_catalog.get_by_id(&notice.session_id).cloned() else {
            return;
        };
        let Some(parent_meta) = self.agent_catalog.get_by_id(&parent).cloned() else {
            return;
        };

        // D1-1 子代理止血（ADR-0053 §2.3）：已封箱（handoff）子会话的收口回合
        // 不是任务结论——封箱回合无 Answer 块,照常推送 Completed 会让父会话
        // 立刻收到空正文「假完成」且 wait_agent 提前 Settled;后继 C' 接管后
        // 才真正回传。终答仍可从子会话 DB 回读（查询式）。
        if matches!(notice.terminal, TurnTerminal::Completed) {
            let sealed = self
                .owners
                .db()
                .read_blocking(|conn| {
                    qaqh_session::db::handoff::session_handed_off(conn, &notice.session_id)
                })
                .unwrap_or(false);
            if sealed {
                log::info!(
                    "[subagent] child {} turn {} sealed by handoff; successor owns continuation, no premature Completed push",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
        }
        let (kind, state_tag, exit) = match notice.terminal {
            TurnTerminal::Completed => (SubagentTerminalKind::Completed, "completed", 0),
            // Interrupted(守护进程重启/执行丢失)不是子代理自身的结论,与
            // Cancelled 同律:不注入正文,防复活父会话。
            // T-1-2：被取消的终态不回传父会话——空正文 + TriggerTurn 会在空闲
            // 父会话开出一轮无输入悬空回合(空 user 块被组装器跳过,请求尾部
            // 悬空)。取消事实由 list/wait 的状态面承载(查询式,不推送);终答
            // 仍可从子会话 DB 回读。彻底贯彻「防复活已取消的父会话」不变量。
            TurnTerminal::Cancelled { .. } | TurnTerminal::Interrupted { .. } => {
                log::info!(
                    "[subagent] child {} turn {} cancelled; answer recoverable from child DB, no parent retrigger",
                    notice.session_id,
                    notice.turn_id
                );
                return;
            }
            TurnTerminal::Failed { .. } => (SubagentTerminalKind::Failed, "error", 1),
        };
        let answer = self
            .owners
            .db()
            .read_blocking({
                let session_id = notice.session_id.clone();
                let turn_id = notice.turn_id.clone();
                move |conn| qaqh_session::db::view::turn_answer_text(conn, &session_id, &turn_id)
            })
            .unwrap_or_default();
        let name = child.role.clone().unwrap_or_else(|| {
            child
                .agent_path
                .as_str()
                .rsplit('/')
                .next()
                .unwrap_or("subagent")
                .to_string()
        });
        let header = if matches!(kind, SubagentTerminalKind::Failed) {
            format!("subagent '{name}' failed (exit={exit})")
        } else {
            format!("subagent '{name}' completed")
        };
        let body = if answer.trim().is_empty() {
            notice.error.clone().unwrap_or_default()
        } else {
            answer
        };
        let text = format!(
            "<qaqh_subagent_result name=\"{name}\" state=\"{state_tag}\" exit=\"{exit}\">\n{header}\n{body}\n</qaqh_subagent_result>"
        );
        let message_id = format!("subagent-result:{}:{}", notice.session_id, notice.turn_id);
        let envelope = InterAgentEnvelope {
            message_id: message_id.clone(),
            root_session_id: child.root_session_id.as_str().to_string(),
            author: child.agent_path.as_str().to_string(),
            recipient: parent_meta.agent_path.as_str().to_string(),
            other_recipients: vec![],
            task_id: None,
            reply_to: Some(trigger.message_id.clone()),
            causation_id: None,
            delivery: InterAgentDelivery::Queue,
            created_at_ms: unix_ms(),
        };
        let command =
            qaqh_ringing::RingingCommand::ConversationSendMessage(ConversationSendMessage {
                text,
                images: vec![],
                attachments: None,
                message_id: Some(message_id),
                input_purpose: InputPurpose::TriggerTurn,
                as_system: false,
                inter_agent: Some(envelope),
                subagent_terminal: Some(SubagentTerminalNotification {
                    child_session_id: notice.session_id.clone(),
                    parent_call_id: trigger.message_id,
                    terminal: kind,
                }),
                widget_context: None,
            });
        let env = qaqh_ringing::RingingWorkerCommandEnvelope::new(
            &parent,
            format!("subagent-terminal:{}", notice.turn_id),
            command,
        );
        if let Err(error) = self.send_ringing(&parent, &env) {
            log::warn!(
                "[subagent] terminal return to parent {parent} failed: {error}; answer recoverable from child {} turn {}",
                notice.session_id,
                notice.turn_id
            );
        } else {
            log::info!(
                "[subagent] terminal return delivered to parent {parent} (child={}, state={state_tag})",
                notice.session_id
            );
        }
    }
}
