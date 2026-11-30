//! `AgentRegistry::messaging` —— 只借用父模块（`super`）的既有定义与状态，
//! 不在这里新增字段。
//!
//! v4.12 P6-2：命令面从 V2 字符串命令枚举收敛为
//! [`InternalSessionCommand`]（7 个单会话变体）。分支语义逐条保留：
//! 冷会话装载顺序、子代理直聊闸、reload 的 provider+工具环境双换血、
//! 撤回两种拒绝原型、取消后连带撤子代理。

use super::*;

use crate::actors::InternalSessionCommand;
use crate::error::{QaqhError, QaqhResult};

use qaqh_agent_runtime::session_loop::PermissionAnswer;

/// 撤回的延后写（v4.12 P6-3）：`truncate_from_turn` 是 owner 泵上的 `async fn`，
/// 树 Actor 必须在**释放树锁之后**才 await 它——本结构是锁内 → 锁外交接的
/// 唯一凭据（`dispatch` 返回它就是「本命令还没执行完」）。
pub struct TruncateWrite {
    pub(crate) loop_: Arc<qaqh_agent_runtime::session_loop::SessionLoop>,
    pub(crate) turn_id: String,
}

/// 撤回失败的稳定错误原型：在飞冲突（「先停止再撤」）与回合不存在
/// （「历史已变，重读快照」）是两种不同的客户端动作，压成一条字符串
/// 等于逼前端 grep 文案。
pub(crate) fn map_truncate_error(
    error: qaqh_agent_runtime::session_loop::LoopError,
) -> QaqhError {
    use qaqh_agent_runtime::session_loop::LoopError;
    use qaqh_session::db::DbError;
    match error {
        LoopError::Db(DbError::TruncateConflict {
            session_id,
            turn_id,
        }) => QaqhError::rejected(
            crate::error::RejectionCode::TurnActive,
            format!(
                "session {session_id} has an active turn {turn_id}; cancel it before truncating"
            ),
        ),
        LoopError::Db(DbError::TurnNotFound {
            session_id,
            turn_id,
        }) => QaqhError::rejected(
            crate::error::RejectionCode::TurnNotFound,
            format!("turn {turn_id} not found in session {session_id}"),
        ),
        other => QaqhError::context("conversation.truncate", other),
    }
}

impl AgentRegistry {
    /// Deliver an internal session command to the native session loop.
    ///
    /// 返回 `Some(..)` 表示命令还差一次**锁外** await：`Truncate` 的落库写在
    /// owner 泵上异步执行，调用方（树 Actor）释放树锁后调
    /// [`SessionLoop::truncate_turn`] 并在那里回执。
    pub fn dispatch(
        &mut self,
        session_id: &str,
        command: &InternalSessionCommand,
    ) -> QaqhResult<Option<TruncateWrite>> {
        if let Some(metadata) = self.agent_catalog.get_by_id(session_id)
            && !metadata.agent_path.is_root()
            && matches!(
                command,
                InternalSessionCommand::SendInput(input) if input.inter_agent.is_none()
            )
        {
            return Err(format!(
                "parent-owned agent {} rejects direct user input without inter-agent metadata",
                metadata.agent_path
            ).into());
        }
        if !self.instances.contains_key(session_id) {
            match command {
                InternalSessionCommand::SendInput(_)
                | InternalSessionCommand::Truncate { .. } => {
                    // 撤回与发消息同源:冷会话先拉起再执行,否则「历史在库里、
                    // owner 泵不在」的不对称会让撤回对未加载的会话静默失效。
                    self.ensure_loaded_for_command(session_id)?;
                }
                InternalSessionCommand::ReloadConfig
                | InternalSessionCommand::CancelTurn { .. } => return Ok(None),
                _ => {
                    return Err(QaqhError::not_found(format!(
                        "session {session_id} is not loaded"
                    )));
                }
            }
        }
        if matches!(command, InternalSessionCommand::SendInput(_)) {
            qaqh_agent_runtime::agent::session_config::session_effective_config(
                &self.owners,
                session_id,
            )
            .map_err(QaqhError::message)?;
        }
        // 撤回只做资格校验：树锁内绝不 await（见 `TruncateWrite` 文档）。
        if let InternalSessionCommand::Truncate { turn_id } = command {
            let instance = self.instances.get(session_id).ok_or_else(|| {
                QaqhError::not_found(format!("session {session_id} is not loaded"))
            })?;
            return Ok(Some(TruncateWrite {
                loop_: Arc::clone(&instance.loop_),
                turn_id: turn_id.clone(),
            }));
        }
        // A config reload replaces the provider *and* the tool environment:
        // the provider swap alone leaves the loop running the new model against
        // the old working directory / sandbox switch (report 2026-10-31 §11.4
        // F11). Both are resolved here, before the write closure.
        let reload = matches!(command, InternalSessionCommand::ReloadConfig).then(|| {
            let config = qaqh_agent_runtime::agent::session_config::session_effective_config(
                &self.owners,
                session_id,
            )?;
            // ADR-0014：reload 统一读会话行；sandbox 由血缘派生，档位与
            // 全局允许列表天花板与普通会话同律（不再有子代理豁免）。
            let session = crate::session_meta::read(&self.owners, session_id)
                .ok_or_else(|| format!("session metadata unavailable for {session_id}"))?;
            let allowed_tools =
                qaqh_agent_runtime::session_agent::assembly::session_tool_allowlist(
                    &session.tool_mode,
                    &session.custom_tools,
                )?;
            let global_allowed_tools = config
                .tool_allowlist_enabled
                .then(|| config.tool_allowlist.clone());
            let role = if self
                .owners
                .session_parent(session_id)
                .map_err(|error| error.to_string())?
                .is_some()
            {
                qaqh_agent_runtime::session_agent::assembly::subagent_sandbox()
            } else {
                qaqh_workspace::tool_api::SandboxMode::Main
            };
            let provider =
                qaqh_agent_runtime::session_agent::assembly::provider_spec(&config, Vec::new())?;
            let workspace_root = super::spawn::ensure_session_workspace(&self.owners, session_id)?;
            // v4.10 P5-3：ToolPolicySnapshot.trusted_dirs = 持久信任库快照
            // （QaqhService 持有的 TrustedFolderStore；spec §2 数据流矩阵）。
            let policy = qaqh_agent_runtime::session_agent::assembly::tool_policy(
                workspace_root,
                config.permission_level,
                role,
                self.trusted_folders.snapshot(),
                config.sandbox.enabled,
            );
            Ok::<_, String>((provider, policy, allowed_tools, global_allowed_tools))
        });
        let write = |instance: &AgentInstance| -> QaqhResult<()> {
            let loop_ = &instance.loop_;
            match command {
                InternalSessionCommand::SendInput(input) => loop_
                    .send_input(input.clone())
                    .map_err(|e| format!("loop input error: {e}").into()),
                InternalSessionCommand::CancelTurn { turn_id } => {
                    loop_.cancel_turn(turn_id.as_deref());
                    Ok(())
                }
                InternalSessionCommand::Truncate { turn_id } => {
                    // 上方已提前返回；同步面永不执行撤回（值仅占位，保持穷尽）。
                    let _ = turn_id;
                    Err(QaqhError::message(
                        "truncate must be awaited outside the tree lock",
                    ))
                }
                InternalSessionCommand::RespondAsk {
                    interaction_id,
                    answers,
                } => {
                    let ans: Vec<(String, Vec<String>)> = answers
                        .iter()
                        .map(|a| (a.question_id.clone(), a.answers.clone()))
                        .collect();
                    loop_.respond_interaction(interaction_id, ans);
                    Ok(())
                }
                InternalSessionCommand::DismissAsk { interaction_id } => {
                    loop_.dismiss_ask(interaction_id);
                    Ok(())
                }
                InternalSessionCommand::RespondPermission {
                    call_id,
                    approved,
                    scope,
                } => {
                    loop_.respond_permission(
                        call_id,
                        PermissionAnswer {
                            approved: *approved,
                            // 持久信任 == 目录级常驻批准；其余作用域不落信任库。
                            trust_folder: matches!(
                                scope,
                                qaqh_core_vocab::PermissionGrantScope::Persistent
                            ),
                            scope: *scope,
                        },
                    );
                    Ok(())
                }
                InternalSessionCommand::ReloadConfig => {
                    let (provider, policy, allowed_tools, global_allowed_tools) = reload
                        .clone()
                        .ok_or_else(|| format!("reload config unavailable for {session_id}"))?
                        .map_err(|error| {
                            format!("reload config failed for {session_id}: {error}")
                        })?;
                    loop_.reload_runtime(provider, policy, allowed_tools, global_allowed_tools);
                    Ok(())
                }
            }
        };
        write(self.instances.get(session_id).expect("loaded instance"))?;
        if matches!(command, InternalSessionCommand::CancelTurn { .. }) {
            self.cancel_subagent_children(session_id);
        }
        Ok(None)
    }

    /// 向所有活跃 worker（含子代理）广播一次配置重载。
    /// 只发给已运行的实例，不触发 spawn。返回失败项列表（seed: error）。
    pub fn broadcast_reload_config(&mut self) -> Vec<String> {
        let sessions: Vec<String> = self.instances.keys().cloned().collect();
        let mut failed = Vec::new();
        for session_id in sessions {
            match self.dispatch(&session_id, &InternalSessionCommand::ReloadConfig) {
                Ok(None) => {}
                Ok(Some(_)) => failed.push(format!(
                    "{session_id}: reload config must complete synchronously"
                )),
                Err(error) => failed.push(format!("{session_id}: {error}")),
            }
        }
        failed
    }

    /// Set root-tree quota limits. Existing in-memory ledgers are dropped;
    /// the durable state stays in `qaqh.db` (v4.4 P1-3: no replay — rows are
    /// re-read from the database on next access).
    pub fn set_quota_limits(&mut self, limits: QuotaLimits) {
        self.quota_limits = limits;
        self.quota_ledgers.clear();
    }

    /// Set the maximum subagent tree depth. `1` means root may spawn children,
    /// but children may not spawn grandchildren.
    pub fn set_max_depth(&mut self, max_depth: usize) {
        self.max_depth = max_depth.max(1);
    }

    /// Set message safety-valve limits. `0` means unlimited.
    pub fn set_message_quota_limits(&mut self, in_flight_per_pair: u64, outbound_per_sender: u64) {
        self.message_in_flight_per_pair = in_flight_per_pair;
        self.message_outbound_per_sender = outbound_per_sender;
    }

    /// Admit one inter-agent send after the caller has resolved the target and
    /// computed the current canonical in-flight count.
    pub(crate) fn admit_outbound_message(
        &mut self,
        root_session_id: &str,
        author_path: &str,
        in_flight: u64,
    ) -> QaqhResult<()> {
        if self.message_in_flight_per_pair > 0 && in_flight >= self.message_in_flight_per_pair {
            return Err(format!(
                "message in-flight limit {} reached for {author_path}",
                self.message_in_flight_per_pair
            )
            .into());
        }
        let attempts = self
            .outbound_attempts
            .entry(root_session_id.to_string())
            .or_default()
            .entry(author_path.to_string())
            .or_insert(0);
        if self.message_outbound_per_sender > 0 && *attempts >= self.message_outbound_per_sender {
            return Err(format!(
                "outbound message limit {} reached for {author_path}",
                self.message_outbound_per_sender
            )
            .into());
        }
        *attempts = attempts.saturating_add(1);
        Ok(())
    }

    /// P2-7 test/ops view for one root ledger.
    #[doc(hidden)]
    pub fn quota_snapshot(
        &mut self,
        root: &str,
    ) -> QaqhResult<qaqh_agent_runtime::quota_ledger::QuotaSnapshot> {
        self.quota_ledger_mut(root)?
            .snapshot()
            .map_err(QaqhError::from)
    }

    pub(super) fn quota_ledger_mut(&mut self, root: &str) -> QaqhResult<&mut QuotaLedger> {
        if !self.quota_ledgers.contains_key(root) {
            let ledger = QuotaLedger::open(root, self.quota_limits, self.owners.db().clone())?;
            self.quota_ledgers.insert(root.to_string(), ledger);
        }
        self.quota_ledgers
            .get_mut(root)
            .ok_or_else(|| format!("quota ledger for {root} missing after open").into())
    }

    pub(super) fn reserve_spawn(
        &mut self,
        root: &str,
        child: &str,
    ) -> QaqhResult<QuotaReservation> {
        self.quota_ledger_mut(root)?
            .reserve(
                QuotaKind::Spawn,
                1,
                format!("subagent-spawn:{child}"),
                Some(child.to_string()),
            )
            .map_err(QaqhError::from)
    }

    pub(super) fn commit_spawn(&mut self, root: &str, reservation_id: &str) -> QaqhResult<()> {
        self.quota_ledger_mut(root)?
            .commit(reservation_id)
            .map_err(QaqhError::from)
    }

    pub(super) fn release_spawn(
        &mut self,
        root: &str,
        reservation_id: &str,
        reason: ReleaseReason,
    ) -> QaqhResult<()> {
        self.quota_ledger_mut(root)?
            .release(reservation_id, reason)
            .map_err(QaqhError::from)
    }
}
