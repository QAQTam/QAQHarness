use super::*;

use crate::actors::InternalSessionCommand;
use crate::error::{QaqhError, QaqhResult};

use crate::session_loop::PermissionAnswer;

pub struct TruncateWrite {
    pub(crate) loop_: Arc<crate::session_loop::SessionLoop>,
    pub(crate) turn_id: String,
}

pub(crate) fn map_truncate_error(
    error: crate::session_loop::LoopError,
) -> QaqhError {
    use crate::session_loop::LoopError;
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
            crate::agent::session_config::session_effective_config(
                &self.owners,
                session_id,
            )
            .map_err(QaqhError::message)?;
        }

        if let InternalSessionCommand::Truncate { turn_id } = command {
            let instance = self.instances.get(session_id).ok_or_else(|| {
                QaqhError::not_found(format!("session {session_id} is not loaded"))
            })?;
            return Ok(Some(TruncateWrite {
                loop_: Arc::clone(&instance.loop_),
                turn_id: turn_id.clone(),
            }));
        }

        let reload = matches!(command, InternalSessionCommand::ReloadConfig).then(|| {
            let config = crate::agent::session_config::session_effective_config(
                &self.owners,
                session_id,
            )?;

            let session = crate::session_meta::read(&self.owners, session_id)
                .ok_or_else(|| format!("session metadata unavailable for {session_id}"))?;
            let allowed_tools =
                crate::session_agent::assembly::session_tool_allowlist(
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
                crate::session_agent::assembly::subagent_sandbox()
            } else {
                qaqh_tools::workspace::tool_api::SandboxMode::Main
            };
            let provider =
                crate::session_agent::assembly::provider_spec(&config, Vec::new())?;
            let workspace_root = super::spawn::ensure_session_workspace(&self.owners, session_id)?;

            let policy = crate::session_agent::assembly::tool_policy(
                workspace_root,
                config.permission_level,
                role,
                self.trusted_folders.snapshot(),
                config.sandbox.enabled,
            );
            Ok::<_, String>((
                session.tool_mode,
                provider,
                policy,
                allowed_tools,
                global_allowed_tools,
            ))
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

                            trust_folder: matches!(
                                scope,
                                qaqh_protocol::PermissionGrantScope::Persistent
                            ),
                            scope: *scope,
                        },
                    );
                    Ok(())
                }
                InternalSessionCommand::ReloadConfig => {
                    let (tool_mode, provider, policy, allowed_tools, global_allowed_tools) = reload
                        .clone()
                        .ok_or_else(|| format!("reload config unavailable for {session_id}"))?
                        .map_err(|error| {
                            format!("reload config failed for {session_id}: {error}")
                        })?;
                    loop_.reload_runtime(
                        &tool_mode,
                        provider,
                        policy,
                        allowed_tools,
                        global_allowed_tools,
                    );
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

    pub fn set_quota_limits(&mut self, limits: QuotaLimits) {
        self.quota_limits = limits;
        self.quota_ledgers.clear();
    }

    pub fn set_max_depth(&mut self, max_depth: usize) {
        self.max_depth = max_depth.max(1);
    }

    pub fn set_message_quota_limits(&mut self, in_flight_per_pair: u64, outbound_per_sender: u64) {
        self.message_in_flight_per_pair = in_flight_per_pair;
        self.message_outbound_per_sender = outbound_per_sender;
    }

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

    #[doc(hidden)]
    pub fn quota_snapshot(
        &mut self,
        root: &str,
    ) -> QaqhResult<crate::quota_ledger::QuotaSnapshot> {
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
