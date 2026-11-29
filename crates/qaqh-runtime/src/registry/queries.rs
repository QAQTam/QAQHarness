//! `AgentRegistry::queries` —— 只借用父模块（`super`）的既有定义与状态，
//! 不在这里新增字段。

use super::*;

use crate::error::{QaqhError, QaqhResult};

/// 空白答复不造 `Some`(取消/空回合没有结论,Outcome.answer 缺席才是诚实面)。
fn non_empty_answer(text: String) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

impl AgentRegistry {
    /// Bounded-cardinality logical memory gauges for the daemon diagnostic API.
    pub fn memory_components(&self) -> Vec<qaqh_memwatch::ComponentMemory> {
        let mut worker_heap = self
            .instances
            .capacity()
            .saturating_mul(std::mem::size_of::<(String, AgentInstance)>());
        let mut session_id_bytes = 0usize;
        let mut session_workers = 0_u64;
        let mut subagent_workers = 0_u64;
        for (session_id, _instance) in &self.instances {
            session_id_bytes = session_id_bytes.saturating_add(session_id.capacity());
            worker_heap = worker_heap.saturating_add(std::mem::size_of::<AgentInstance>());
            // ADR-0014：gauge 口径不变，血缘取内存 parent/child 索引。
            if self.supervisor.parent_of(session_id).is_some() {
                subagent_workers += 1;
            } else {
                session_workers += 1;
            }
        }
        // 回合循环不缓存上下文:消息流每回合从 SQLite 组装,无 mailbox/索引
        // 常驻(旧 actor 的 context/mailbox gauges 随旧框架移除)。
        vec![
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.workers".into(),
                item_count: self.instances.len() as u64,
                payload_bytes: Some(session_id_bytes as u64),
                heap_estimate_bytes: Some(worker_heap as u64),
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.lifecycle_maps".into(),
                item_count: self
                    .residency
                    .len()
                    .saturating_add(self.quota_ledgers.len())
                    .saturating_add(self.outbound_attempts.len())
                    .saturating_add(self.outbound_attempts.len())
                    as u64,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.session_workers".into(),
                item_count: session_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
            qaqh_memwatch::ComponentMemory {
                name: "agent_registry.subagent_workers".into(),
                item_count: subagent_workers,
                payload_bytes: None,
                heap_estimate_bytes: None,
                ..Default::default()
            },
        ]
    }

    /// Read logical metadata by stable `AgentId = session_id`.
    pub fn agent_metadata(&self, agent_id: &str) -> Option<AgentMetadata> {
        self.agent_catalog.get_by_id(agent_id).cloned()
    }

    /// 运行中会话的回合循环句柄(宿主 wait_agent/诊断用)。
    pub fn loop_for(
        &self,
        session_id: &str,
    ) -> Option<Arc<qaqh_agent_runtime::session_loop::SessionLoop>> {
        self.instances.get(session_id).map(|instance| {
            let loop_ = &instance.loop_;
            Arc::clone(loop_)
        })
    }

    /// List logical agents for a caller, resolving relative prefixes below the
    /// caller's path and constraining absolute prefixes to the same root tree.
    pub fn list_agents_for_caller(
        &mut self,
        caller_session_id: &str,
        path_prefix: &str,
    ) -> QaqhResult<Vec<AgentMetadata>> {
        self.ensure_agent_projection(caller_session_id)?;
        let caller = self
            .agent_catalog
            .get_by_id(caller_session_id)
            .cloned()
            .ok_or_else(|| format!("caller agent metadata missing for {caller_session_id}"))?;
        let prefix = caller
            .agent_path
            .resolve(path_prefix)
            .map_err(|error| format!("invalid path prefix {path_prefix:?}: {error}"))?;
        if prefix.is_morpheus() != caller.agent_path.is_morpheus() {
            return Err(format!(
                "path prefix {prefix} crosses agent namespaces from {}",
                caller.agent_path
            )
            .into());
        }
        Ok(self
            .agent_catalog
            .list_prefix(caller.root_session_id.as_str(), &prefix))
    }

    /// List logical agents with their explicit status and residency snapshot.
    ///
    /// Status is derived from the loop's live activity state while loaded and
    /// from the business database once unloaded. Residency comes from the
    /// registry's explicit lifecycle map; it is never inferred from the worker
    /// table.
    pub fn list_agents_with_state_for_caller(
        &mut self,
        caller_session_id: &str,
        path_prefix: &str,
    ) -> QaqhResult<Vec<ListedAgent>> {
        let agents = self.list_agents_for_caller(caller_session_id, path_prefix)?;
        let mut listed = Vec::with_capacity(agents.len());
        for agent in agents {
            let residency = self.agent_residency(agent.agent_id.as_str());
            let (status, outcome) = self.listed_agent_status(&agent, residency)?;
            listed.push(ListedAgent {
                root_session_id: agent.root_session_id.as_str().to_string(),
                agent_id: agent.agent_id.as_str().to_string(),
                agent_path: agent.agent_path.as_str().to_string(),
                parent_agent_path: agent
                    .parent_agent_path
                    .as_ref()
                    .map(|path| path.as_str().to_string()),
                nickname: agent.nickname.clone(),
                role: agent.role.clone(),
                status,
                residency,
                created_at_ms: agent.created_at_ms,
                // ADR-0014 终态由 canonical 回合状态承载;outcome 是该状态的
                // 只读投影(最近终态 + answer 块),wait_agent 的结果面据此取答。
                outcome,
            });
        }
        Ok(listed)
    }

    pub(super) fn agent_residency(&self, agent_id: &str) -> ListedAgentResidency {
        self.residency
            .get(agent_id)
            .copied()
            .unwrap_or(ListedAgentResidency::Unloaded)
    }

    pub(super) fn set_agent_residency(&mut self, agent_id: &str, residency: ListedAgentResidency) {
        self.residency.insert(agent_id.to_string(), residency);
    }

    pub(super) fn listed_agent_status(
        &self,
        agent: &AgentMetadata,
        residency: ListedAgentResidency,
    ) -> QaqhResult<(ListedAgentStatus, Option<qaqh_subagent::AgentOutcome>)> {
        if residency == ListedAgentResidency::Loaded
            && let Some(instance) = self.instances.get(agent.agent_id.as_str())
        {
            let loop_ = &instance.loop_;
            if loop_.waiting_user() {
                return Ok((ListedAgentStatus::WaitingUser, None));
            }
            if loop_.turn_inflight() {
                return Ok((ListedAgentStatus::Running, None));
            }
            // 装载且空闲:回合事实统一以业务库最近终态为权威(与卸载路径
            // 同源,内存态不另立口径——旧「loaded 恒 Running」让 wait_agent
            // 在子代理收工后永远读到 running)。
        }

        // 未加载/装载空闲:业务库直读。运行相位优先;回合历史读最近终态。
        match self.owners.session_run_state(agent.agent_id.as_str()) {
            Ok(qaqh_session::owner::SessionRunState::Running) => {
                Ok((ListedAgentStatus::Running, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Waiting) => {
                Ok((ListedAgentStatus::WaitingUser, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Cancelling) => {
                Ok((ListedAgentStatus::Running, None))
            }
            Ok(qaqh_session::owner::SessionRunState::NeverStarted) => {
                Ok((ListedAgentStatus::PendingInit, None))
            }
            Ok(qaqh_session::owner::SessionRunState::Idle) => {
                self.last_terminal_projection(agent.agent_id.as_str())
            }
            Err(error) => Err(format!("business status for {}: {error}", agent.agent_id).into()),
        }
    }

    /// 最近终态权威投影(ADR-0018 outcome 面):状态 = 最近终态,outcome =
    /// 终答(answer 块)+ 退出码。Cancelled/Interrupted 不造答案(取消没有
    /// 结论);有回合史但终态行缺失按 PendingInit 如实呈现,不猜。
    fn last_terminal_projection(
        &self,
        session_id: &str,
    ) -> QaqhResult<(ListedAgentStatus, Option<qaqh_subagent::AgentOutcome>)> {
        let session = session_id.to_string();
        let row = self
            .owners
            .db()
            .read_blocking(move |conn| {
                let Some((turn_id, terminal)) =
                    qaqh_session::db::turns::last_turn_terminal(conn, &session)?
                else {
                    return Ok(None);
                };
                let answer = qaqh_session::db::view::turn_answer_text(conn, &session, &turn_id)?;
                Ok::<_, qaqh_session::db::DbError>(Some((terminal, answer)))
            })
            .map_err(|error| format!("terminal projection for {session_id}: {error}"))?;
        Ok(match row {
            None => (ListedAgentStatus::PendingInit, None),
            Some((qaqh_core_vocab::TurnTerminal::Completed, answer)) => (
                ListedAgentStatus::Completed,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer),
                    exit_code: 0,
                }),
            ),
            Some((qaqh_core_vocab::TurnTerminal::Failed { message, .. }, answer)) => (
                ListedAgentStatus::Errored,
                Some(qaqh_subagent::AgentOutcome {
                    answer: non_empty_answer(answer).or(Some(message)),
                    exit_code: 1,
                }),
            ),
            Some(
                (
                    qaqh_core_vocab::TurnTerminal::Cancelled { .. }
                    | qaqh_core_vocab::TurnTerminal::Interrupted { .. },
                    _,
                ),
            ) => (ListedAgentStatus::Interrupted, None),
        })
    }

    /// 目标会话内存面在飞判定(无 IO):活动回合或收口→排水衔接窗口任一存在即
    /// 在飞。wait_agent 的 settled 判据必须叠加本面:`send_input` 同步置内存
    /// 活动槽,`PersistStartTurn` 经驱动器异步落库,DB 的 Idle 存在落库空窗——
    /// 单看 DB 会在子代理刚被触发时假醒(Settled);同时不把空闲态显式
    /// `mode="queue"` (`QueueOnly`) 入队误判为在飞。
    pub fn session_inflight(&self, session_id: &str) -> bool {
        self.instances
            .get(session_id)
            .is_some_and(|instance| instance.loop_.turn_inflight())
    }

    /// Resolve a caller-relative or absolute target path within the caller's
    /// root tree.
    pub fn resolve_agent_for_caller(
        &mut self,
        caller_session_id: &str,
        target: &str,
    ) -> QaqhResult<AgentMetadata> {
        self.ensure_agent_projection(caller_session_id)?;
        // ADR-0014：session id 寻址（可跨 root）。UUID 含 '-'，自然名
        // （[a-z0-9_]）不含 → 无歧义。
        if target.contains('-') {
            if let Some(metadata) = self.agent_catalog.get_by_id(target).cloned() {
                return Ok(metadata);
            }
            let exists = self
                .owners
                .db()
                .read_blocking({
                    let target = target.to_string();
                    move |conn| qaqh_session::db::sessions::session_exists(conn, &target)
                })
                .map_err(QaqhError::message)?;
            if exists {
                self.ensure_agent_projection(target)?;
                return self
                    .agent_catalog
                    .get_by_id(target)
                    .cloned()
                    .ok_or_else(|| format!("target projection missing for {target}").into());
            }
        }
        let caller = self
            .agent_catalog
            .get_by_id(caller_session_id)
            .cloned()
            .ok_or_else(|| format!("caller agent metadata missing for {caller_session_id}"))?;
        let target_path = caller
            .agent_path
            .resolve(target)
            .map_err(|error| format!("invalid target agent path {target:?}: {error}"))?;
        if target_path.is_morpheus() != caller.agent_path.is_morpheus() {
            return Err(format!(
                "target {target_path} crosses agent namespaces from {}",
                caller.agent_path
            )
            .into());
        }
        self.agent_catalog
            .get_by_path(caller.root_session_id.as_str(), &target_path)
            .cloned()
            .ok_or_else(|| format!("target agent not found: {target_path}").into())
    }

    /// ADR-0014：懒投影——catalog 与 supervisor 边从会话行血缘派生，名字取
    /// `SubagentSpawned` effect（缺席回落 id 派生名）。平行权威退役：重启后
    /// 寻址 / T-1-4 取消传播 / 超时扫描都经此重建，不需要内存档案。
    pub(super) fn ensure_agent_projection(&mut self, session_id: &str) -> QaqhResult<()> {
        if session_id.is_empty() || self.agent_catalog.get_by_id(session_id).is_some() {
            return Ok(());
        }
        let parent = self
            .owners
            .session_parent(session_id)
            .map_err(|error| format!("business parent lookup for {session_id}: {error}"))?;
        let Some(parent) = parent else {
            self.register_root_agent(session_id, unix_ms())?;
            return Ok(());
        };
        self.ensure_agent_projection(&parent)?;
        let parent_meta = self
            .agent_catalog
            .get_by_id(&parent)
            .cloned()
            .ok_or_else(|| format!("parent projection missing for {parent}"))?;
        if self.spawn_names.is_none() {
            self.spawn_names = Some(
                self.owners
                    .db()
                    .read_blocking(|conn| qaqh_session::db::view::spawn_names(conn))
                    .map_err(QaqhError::message)?,
            );
        }
        let name = self
            .spawn_names
            .as_ref()
            .and_then(|names| names.get(session_id).cloned())
            .unwrap_or_else(|| {
                // D1-1 止血 1 配套：fallback 名必须收敛到合法 segment 词表
                // （[a-z0-9_]）——会话 id 含 ULID 大写，原实现产出的
                // `sub_ses_01M8KT…` 令父权会话的冷投影（handoff 后继 fork
                // 后的 ensure_loaded）当场 spawn 失败。无 spawn 效果记录的
                // 会话只可能是 fork 后继/孤儿投影，名字稳定即可；正式的
                // 成员名继承归 27.0.0-alpha.1（ADR-0053 TeamMember.name）。
                format!(
                    "sub_{}",
                    session_id
                        .replace('-', "")
                        .chars()
                        .take(12)
                        .collect::<String>()
                )
                .to_ascii_lowercase()
            });
        let child_path = parent_meta
            .agent_path
            .child(&name)
            .map_err(|error| format!("invalid projected child name {name:?}: {error}"))?;
        let metadata = AgentMetadata {
            root_session_id: parent_meta.root_session_id.clone(),
            agent_id: session_id.to_string(),
            agent_path: child_path,
            parent_agent_path: Some(parent_meta.agent_path.clone()),
            nickname: None,
            role: Some(name),
            created_at_ms: unix_ms(),
        };
        self.agent_catalog
            .register_with_alias(metadata, Some(session_id))
            .map_err(|error| -> QaqhError { error.into() })?;
        self.supervisor
            .link(&parent, session_id)
            .map_err(QaqhError::from)?;
        Ok(())
    }

    pub fn activities(&self) -> Vec<crate::ringing::views::SessionActivity> {
        let now = unix_ms().max(0) as u64;
        self.instances
            .values()
            .map(|instance| self.activity_of(instance, now))
            .collect()
    }

    pub fn activity(&self, session_id: &str) -> Option<crate::ringing::views::SessionActivity> {
        let instance = self.instances.get(session_id)?;
        Some(self.activity_of(instance, unix_ms().max(0) as u64))
    }

    fn activity_of(
        &self,
        instance: &AgentInstance,
        now: u64,
    ) -> crate::ringing::views::SessionActivity {
        let loop_ = &instance.loop_;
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
        crate::ringing::views::SessionActivity {
            session_id: instance.session_id.clone(),
            state,
            turn_id: loop_.active_turn(),
            seq: 0,
            updated_at: now,
        }
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        self.instances.contains_key(session_id)
    }

    /// v4.4 `P1-0b`（L-01.2）：运行态**值类型**快照，只读 `instances` 内存态，
    /// 零 IO，供调用方**放掉 `registry` 锁之后**在锁外完成 DB 读写与逐行状态计算。
    ///
    /// 键集合与原逐条 `is_running` 判定同源（两者都是 `self.instances` 的键），
    /// 值与原逐行重扫 `activities().find(..).map(|a| a.state)` 同源
    /// （`activities()` 本就由 `instances.values()` 全量派生），因此语义逐字不变。
    /// 同时把 `list_sessions` 原先 O(行×实例) 的锁内全表重扫降为一趟快照。
    pub fn run_state_snapshot(&self) -> HashMap<String, crate::ringing::views::SessionActivityState> {
        self.activities()
            .into_iter()
            .map(|activity| (activity.session_id, activity.state))
            .collect()
    }
}
