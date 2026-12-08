
use std::time::{Duration, Instant};

use crate::session_input::InterAgentEnvelope;
use qaqh_protocol::InputPurpose;
use qaqh_subagent::{
    HostFuture, InterruptAgentRequest, InterruptedAgent, ListedAgent, SendAgentMessageRequest,
    SentAgentMessage,
    SpawnSubagentRequest, SpawnedSubagent, SubagentHost, TaskBoardArtifact, TaskBoardHost,
    TaskBoardTask, TaskClaimAction, TaskClaimRequest, TaskCloseAction, TaskCloseRequest,
    TaskCreateRequest, TaskListPage, TaskListRequest, TaskUpdateAction, TaskUpdateRequest,
    WaitAgentOutcome, WaitAgentRequest,
};

use super::QaqhService;

use qaqh_session::db::team as dbteam;

struct CallerContext {
    team_id: String,
    actor_member_id: String,
    actor_session_id: String,
    lead_member_id: String,
    lead_head_session_id: String,
}

impl QaqhService {

    fn count_in_flight_messages(
        &self,
        target_session_id: &str,
        _author: &str,
        _recipient: &str,
    ) -> Result<u64, String> {

        let pending = self.root_directory().with_tree_read(
            target_session_id,
            |registry| {
                registry
                    .loop_for(target_session_id)
                    .map(|loop_| loop_.pending_inputs() as u64)
                    .unwrap_or(0)
            },
        )?;
        Ok(pending)
    }
}

impl SubagentHost for QaqhService {
    fn spawn_subagent<'a>(
        &'a self,
        request: SpawnSubagentRequest<'a>,
    ) -> HostFuture<'a, Result<SpawnedSubagent, String>> {
        Box::pin(async move {
            let SpawnSubagentRequest {
                parent_session_id,
                requested_name,
                tools,
                selection,
                workspace,
                fork,
                interaction_policy,
            } = request;

            let spawned = self
                .root_directory()
                .spawn_subagent(
                    parent_session_id,
                    requested_name,
                    tools,
                    selection,
                    workspace,
                    fork,
                    interaction_policy,
                )
                .await
                .map_err(|error| error.to_string())?;
            log::info!(
                "[TEAM-HOST] spawned teammate member={} name={} tools={}",
                spawned.member_id,
                spawned.name,
                tools.len()
            );
            Ok(SpawnedSubagent {
                child_session_id: spawned.child_session_id,
                team_id: spawned.team_id,
                member_id: spawned.member_id,
                name: spawned.name,
            })
        })
    }

    fn list_agents<'a>(
        &'a self,
        caller_session_id: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>> {
        Box::pin(async move {
            self.root_directory()
                .with_tree(caller_session_id, |registry| {
                    registry.list_agents_with_state_for_caller(caller_session_id)
                })?
                .map_err(|error| error.to_string())
        })
    }

    fn send_agent_message<'a>(
        &'a self,
        request: SendAgentMessageRequest<'a>,
    ) -> HostFuture<'a, Result<SentAgentMessage, String>> {
        Box::pin(async move {
            if request.text.trim().is_empty() {
                return Err("agent message text must not be empty".to_string());
            }
            let target_ref = request.target.trim();
            if target_ref.starts_with('@') {
                return Err(format!(
                    "broadcast target {target_ref:?} is not supported; send to one agent at a time"
                ));
            }
            if request.delivery == qaqh_subagent::InterAgentDelivery::Interrupt {
                return Err("interrupt delivery is not implemented yet".to_string());
            }

            let (caller, target) = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    let target =
                        registry.resolve_member_for_caller(request.caller_session_id, request.target)?;
                    let caller = registry
                        .member_identity(request.caller_session_id)
                        .ok_or_else(|| {
                            format!(
                                "caller team membership missing for {}",
                                request.caller_session_id
                            )
                        })?;
                    Ok((caller, target))
                })?
                .map_err(|error: String| error.to_string())?;
            if caller.head_session_id == target.head_session_id {
                return Err("cannot send an agent message to self".to_string());
            }

            let in_flight = self.count_in_flight_messages(
                target.head_session_id.as_str(),
                caller.member_id.as_str(),
                target.member_id.as_str(),
            )?;
            {
                let caller_team = caller.team_id.clone();
                let author = caller.member_id.clone();
                let tree_key = caller.head_session_id.clone();
                self.root_directory()
                    .with_tree(&tree_key, |registry| {
                        registry.admit_outbound_message(&caller_team, &author, in_flight)
                    })?
                    .map_err(|error| error.to_string())?;
            }

            let message_id = format!("msg_{}", crate::generate_ulid());

            let envelope = InterAgentEnvelope {
                message_id: message_id.clone(),
                root_session_id: caller.team_id.clone(),
                author: caller.head_session_id.clone(),
                recipient: target.head_session_id.clone(),
                other_recipients: vec![],
                task_id: None,
                reply_to: None,
                causation_id: None,
                delivery: request.delivery,
                created_at_ms: (nanos() / 1_000_000) as i64,
            };
            let input_purpose = match request.delivery {
                qaqh_subagent::InterAgentDelivery::Queue => {
                    InputPurpose::QueueOnly
                }
                qaqh_subagent::InterAgentDelivery::Trigger => {
                    InputPurpose::TriggerTurn
                }
                qaqh_subagent::InterAgentDelivery::Steer => {
                    InputPurpose::Steer
                }
                qaqh_subagent::InterAgentDelivery::Interject => {
                    InputPurpose::Interject
                }
                qaqh_subagent::InterAgentDelivery::Interrupt => unreachable!(),
            };
            self.root_directory()
                .dispatch(
                    target.head_session_id.as_str(),
                    crate::actors::InternalSessionCommand::SendInput(
                        crate::session_input::SessionTurnInput {
                            text: request.text.to_string(),
                            message_id: Some(message_id.clone()),
                            input_purpose,
                            inter_agent: Some(envelope),
                            ..Default::default()
                        },
                    ),
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(SentAgentMessage {
                message_id,
                recipient: target.name,
                delivery: request.delivery,
            })
        })
    }

    fn wait_agent<'a>(
        &'a self,
        request: WaitAgentRequest<'a>,
    ) -> HostFuture<'a, Result<WaitAgentOutcome, String>> {
        Box::pin(async move {
            let WaitAgentRequest {
                caller_session_id,
                timeout,
                should_cancel,
                targets,
            } = request;
            if targets.is_empty() {

                return Err("wait_agent requires at least one target session id".to_string());
            }
            self
                .wait_for_agent_outcomes(caller_session_id, timeout, should_cancel, targets)
                .await
        })
    }

    fn interrupt_agent<'a>(
        &'a self,
        request: InterruptAgentRequest<'a>,
    ) -> HostFuture<'a, Result<InterruptedAgent, String>> {
        Box::pin(async move {

            let (target, previous_status) = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    let caller = registry
                        .member_identity(request.caller_session_id)
                        .ok_or_else(|| {
                            format!(
                                "caller team membership missing for {}",
                                request.caller_session_id
                            )
                        })?;
                    let target =
                        registry.resolve_member_for_caller(request.caller_session_id, request.target)?;
                    if caller.member_id == target.member_id {
                        return Err("cannot interrupt self".to_string());
                    }

                    let target_id = target.head_session_id.as_str();
                    if !registry.is_running(target_id) {
                        return Ok((
                            target,
                            Some("unloaded".to_string()),
                        ));
                    }
                    let previous_status = registry
                        .activity(target_id)
                        .map(|activity| match activity.state {
                            qaqh_protocol::ActivityState::Idle => "idle",
                            qaqh_protocol::ActivityState::Running => "running",
                            qaqh_protocol::ActivityState::WaitingUser => "waiting_user",
                            qaqh_protocol::ActivityState::Cancelling => "cancelling",
                        })
                        .unwrap_or("running")
                        .to_string();
                    Ok((target, Some(previous_status)))
                })?
                .map_err(|error| error.to_string())?;

            let target_id = target.head_session_id.as_str();
            let Some(previous_status) = previous_status else {
                unreachable!("interrupt resolution always yields a status");
            };
            if previous_status == "unloaded" {
                return Ok(InterruptedAgent {
                    recipient: target.name.clone(),
                    previous_status,
                });
            }
            self.root_directory()
                .dispatch(
                    target_id,
                    crate::actors::InternalSessionCommand::CancelTurn { turn_id: None },
                )
                .await
                .map_err(|error| error.to_string())?;
            Ok(InterruptedAgent {
                recipient: target.name,
                previous_status,
            })
        })
    }

}

const MAX_TASKS_PER_ROOT: usize = 1024;

impl TaskBoardHost for QaqhService {
    fn task_create(&self, request: TaskCreateRequest<'_>) -> Result<TaskBoardTask, String> {
        if request.title.trim().is_empty() {
            return Err("task title must not be empty".to_string());
        }

        let mut write_scopes: Vec<String> = Vec::new();
        for scope in request.write_scopes {
            let normalized = qaqh_subagent::normalize_write_scope(scope)?;
            if !write_scopes.contains(&normalized) {
                write_scopes.push(normalized);
            }
        }
        if write_scopes.len() > 16 {
            return Err("a task may declare at most 16 write scopes".to_string());
        }
        let caller = self.caller_context(request.caller_session_id)?;
        let description_content_id = request
            .description_ref
            .map(canonical_content_ref)
            .transpose()?
            .map(|canonical| canonical.trim_start_matches("sha256:").to_string());
        let task_id = format!("task_{}", crate::generate_ulid());
        let closure_task_id = task_id.clone();
        let now = unix_ms();
        let title = request.title.trim().to_string();
        let caller_session = request.caller_session_id.to_string();
        self.owners
            .db()
            .write_blocking(move |conn| {
                let tx = conn.transaction()?;
                if dbteam::task_count(&tx, &caller.team_id)? >= MAX_TASKS_PER_ROOT as i64 {
                    return Err(qaqh_session::db::DbError::Corrupt(format!(
                        "task board limit {MAX_TASKS_PER_ROOT} reached for this root tree"
                    )));
                }
                if let Some(content_id) = description_content_id.as_deref()
                    && !qaqh_session::db::copy_session_content(
                        &tx,
                        &caller.actor_session_id,
                        &caller.lead_head_session_id,
                        content_id,
                    )?
                {
                    return Err(qaqh_session::db::DbError::Corrupt(format!(
                        "task description content {content_id} not found for session {}",
                        caller.actor_session_id
                    )));
                }
                dbteam::task_insert(
                    &tx,
                    &dbteam::NewTeamTask {
                        task_id: closure_task_id.as_str(),
                        team_id: &caller.team_id,
                        title: &title,
                        description_ref: description_content_id.as_deref(),
                        write_scopes: &write_scopes,
                        created_by: &caller.actor_member_id,
                        created_at_ms: now,
                    },
                )?;
                tx.commit()?;
                Ok(())
            })
            .map_err(|error| format!("task_create failed: {error}"))?;
        self.task_get(&caller_session, task_id.as_str())
    }

    fn task_claim(&self, request: TaskClaimRequest<'_>) -> Result<TaskBoardTask, String> {
        let caller = self.caller_context(request.caller_session_id)?;
        let now = unix_ms();
        let task_id = request.task_id.to_string();
        let closure_task_id = task_id.clone();
        let caller_session = request.caller_session_id.to_string();
        let action = request.action;
        self.owners
            .db()
            .write_blocking(move |conn| {
                match action {
                    TaskClaimAction::Claim => dbteam::task_claim(
                        conn,
                        &caller.team_id,
                        &closure_task_id,
                        &caller.actor_member_id,
                        now,
                    ),
                    TaskClaimAction::Release => dbteam::task_release(
                        conn,
                        &caller.team_id,
                        &closure_task_id,
                        &caller.actor_member_id,
                        now,
                    ),
                }
                .map_err(qaqh_session::db::DbError::Corrupt)
            })
            .map_err(|error| format!("task_claim failed: {error}"))?;
        self.task_get(&caller_session, &task_id)
    }

    fn task_update(&self, request: TaskUpdateRequest<'_>) -> Result<TaskBoardTask, String> {
        let caller = self.caller_context(request.caller_session_id)?;
        let now = unix_ms();
        let task_id = request.task_id.to_string();
        let closure_task_id = task_id.clone();
        let caller_session = request.caller_session_id.to_string();
        let action = request.action;
        let depends_on = request.depends_on.map(str::to_string);
        let artifact_ref = request.artifact_ref.map(str::to_string);
        let media_type = request.media_type.map(str::to_string);
        let acceptance = request.acceptance.map(<[String]>::to_vec);

        let reassign_path = if action == TaskUpdateAction::Reassign {
            if caller.actor_member_id != caller.lead_member_id {
                return Err("task reassign is lead-only; ask the lead agent".to_string());
            }
            let owner = request
                .owner
                .ok_or_else(|| "task_update reassign requires owner".to_string())?;
            let target = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    registry.resolve_member_for_caller(request.caller_session_id, owner)
                })?
                .map_err(|error| error.to_string())?;
            target.member_id
        } else {
            String::new()
        };
        self.owners
            .db()
            .write_blocking(move |conn| match action {
                TaskUpdateAction::AddDependency => {
                    let depends_on = depends_on.ok_or_else(|| {
                        qaqh_session::db::DbError::Corrupt(
                            "task_update add_dependency requires depends_on".into(),
                        )
                    })?;
                    dbteam::task_add_dependency(
                        conn,
                        &caller.team_id,
                        &closure_task_id,
                        &depends_on,
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)
                }
                TaskUpdateAction::AttachArtifact => {
                    let artifact_ref = artifact_ref.ok_or_else(|| {
                        qaqh_session::db::DbError::Corrupt(
                            "task_update attach_artifact requires artifact_ref".into(),
                        )
                    })?;
                    let media_type = media_type.ok_or_else(|| {
                        qaqh_session::db::DbError::Corrupt(
                            "task_update attach_artifact requires media_type".into(),
                        )
                    })?;
                    let content_id = canonical_content_ref(&artifact_ref)
                        .map_err(qaqh_session::db::DbError::Corrupt)?
                        .trim_start_matches("sha256:")
                        .to_string();
                    let tx = conn.transaction()?;
                    dbteam::task_attach_artifact(
                        &tx,
                        &caller.team_id,
                        &closure_task_id,
                        &content_id,
                        &media_type,
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)?;
                    if !qaqh_session::db::copy_session_content(
                        &tx,
                        &caller.actor_session_id,
                        &caller.lead_head_session_id,
                        &content_id,
                    )? {
                        return Err(qaqh_session::db::DbError::Corrupt(format!(
                            "task artifact content {artifact_ref} not found for session {}",
                            caller.actor_session_id
                        )));
                    }
                    tx.commit()?;
                    Ok(())
                }
                TaskUpdateAction::SetAcceptance => {
                    let acceptance = acceptance.ok_or_else(|| {
                        qaqh_session::db::DbError::Corrupt(
                            "task_update set_acceptance requires acceptance".into(),
                        )
                    })?;
                    let items_json = serde_json::to_string(&acceptance).map_err(|error| {
                        qaqh_session::db::DbError::Corrupt(format!("acceptance json: {error}"))
                    })?;
                    dbteam::task_set_acceptance(
                        conn,
                        &caller.team_id,
                        &closure_task_id,
                        &items_json,
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)
                }
                TaskUpdateAction::Reassign => dbteam::task_reassign(
                    conn,
                    &caller.team_id,
                    &closure_task_id,
                    &reassign_path,
                    now,
                )
                .map_err(qaqh_session::db::DbError::Corrupt),
            })
            .map_err(|error| format!("task_update failed: {error}"))?;
        self.task_get(&caller_session, &task_id)
    }

    fn task_close(&self, request: TaskCloseRequest<'_>) -> Result<TaskBoardTask, String> {
        let caller = self.caller_context(request.caller_session_id)?;
        let now = unix_ms();
        let task_id = request.task_id.to_string();
        let closure_task_id = task_id.clone();
        let caller_session = request.caller_session_id.to_string();
        let action = request.action;
        let result_ref = request
            .result_ref
            .map(canonical_content_ref)
            .transpose()?;
        let reason = request.reason.unwrap_or("cancelled").to_string();
        self.owners
            .db()
            .write_blocking(move |conn| match action {
                TaskCloseAction::Complete => {
                    let tx = conn.transaction()?;
                    dbteam::task_complete(
                        &tx,
                        &caller.team_id,
                        &closure_task_id,
                        &caller.actor_member_id,
                        result_ref.as_deref(),
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)?;
                    if let Some(result_ref) = result_ref.as_deref() {
                        let content_id = result_ref.strip_prefix("sha256:").unwrap_or(result_ref);
                        if !qaqh_session::db::copy_session_content(
                            &tx,
                            &caller.actor_session_id,
                            &caller.lead_head_session_id,
                            content_id,
                        )? {
                            return Err(qaqh_session::db::DbError::Corrupt(format!(
                                "task result content {result_ref} not found for session {}",
                                caller.actor_session_id
                            )));
                        }
                    }
                    tx.commit()?;
                    Ok(())
                }
                TaskCloseAction::Close => {
                    dbteam::task_close(conn, &caller.team_id, &closure_task_id, now)
                        .map_err(qaqh_session::db::DbError::Corrupt)
                }
                TaskCloseAction::Cancel => dbteam::task_cancel(
                    conn,
                    &caller.team_id,
                    &closure_task_id,
                    &reason,
                    now,
                )
                .map_err(qaqh_session::db::DbError::Corrupt),
            })
            .map_err(|error| format!("task_close failed: {error}"))?;
        self.task_get(&caller_session, &task_id)
    }

    fn task_list(&self, request: TaskListRequest<'_>) -> Result<TaskListPage, String> {
        if request.owner.is_some() && request.unowned.is_some() {
            return Err("owner and unowned filters cannot be combined".to_string());
        }
        let caller = self.caller_context(request.caller_session_id)?;
        let state_filter = match request.state {
            Some(state) => Some(normalize_task_state_filter(&state)?),
            None => None,
        };
        let root = caller.team_id.clone();
        let rows = self
            .owners
            .db()
            .read_blocking(move |conn| {
                dbteam::task_list(conn, &root, state_filter.as_deref())
            })
            .map_err(|error| format!("task_list failed: {error}"))?;
        let mut tasks = task_dtos(&rows);
        if let Some(owner) = request.owner {
            tasks.retain(|task| task.owner.as_deref() == Some(owner));
        }
        if let Some(unowned) = request.unowned {
            tasks.retain(|task| task.owner.is_none() == unowned);
        }
        if let Some(ready) = request.ready {
            tasks.retain(|task| task.ready == ready);
        }
        let limit = request.limit.unwrap_or(50);
        if limit == 0 || limit > 100 {
            return Err("limit must be an integer from 1 through 100".to_string());
        }
        let cursor = request.cursor.unwrap_or(0);
        let next = cursor.saturating_add(limit);
        let next_cursor = usize::try_from(next)
            .map(|next| (next < tasks.len()).then_some(next as u64))
            .unwrap_or(None);
        let tasks = tasks
            .into_iter()
            .skip(usize::try_from(cursor).unwrap_or(usize::MAX))
            .take(limit as usize)
            .collect();
        Ok(TaskListPage { tasks, next_cursor })
    }
}

impl QaqhService {

    async fn wait_for_agent_outcomes(
        &self,
        caller_session_id: &str,
        timeout: std::time::Duration,
        should_cancel: &(dyn Fn() -> bool + Sync),
        targets: &[String],
    ) -> Result<WaitAgentOutcome, String> {
        let caller_session = caller_session_id.to_string();
        let targets_owned: Vec<String> = targets.to_vec();
        let deadline = Instant::now() + timeout;
        loop {
            if should_cancel() {
                return Ok(WaitAgentOutcome::Cancelled);
            }
            let all_finished = {
                self.root_directory()
                    .with_tree(&caller_session, |registry| {
                        let mut settled = true;
                        for target in &targets_owned {
                            let member = registry
                                .resolve_member_for_caller(&caller_session, target)
                                .map_err(|error| error.to_string())
                                .map_err(crate::error::QaqhError::message)?;
                            let head = member.head_session_id.clone();
                            let idle = matches!(
                                registry.owners.session_run_state(head.as_str()),
                                Ok(qaqh_session::owner::SessionRunState::Idle)
                            ) && !registry.session_inflight(head.as_str());
                            if !idle {
                                settled = false;
                                break;
                            }
                            let sealed = registry
                                .owners
                                .db()
                                .read_blocking(move |conn| {
                                    qaqh_session::db::handoff::session_handed_off(conn, &head)
                                })
                                .unwrap_or(true);
                            if sealed {
                                settled = false;
                                break;
                            }
                        }
                        Ok::<bool, crate::error::QaqhError>(settled)
                    })?
                    .map_err(|error| error.to_string())?
            };
            if all_finished {
                return Ok(WaitAgentOutcome::Settled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(WaitAgentOutcome::TimedOut);
            }

            tokio::time::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(25)),
            )
            .await;
        }
    }

    #[doc(hidden)]
    pub async fn stop_team(&self, team_id: &str) -> Result<usize, String> {
        let members = self
            .owners
            .db()
            .read_blocking({
                let owned = team_id.to_string();
                move |conn| dbteam::member_list(conn, &owned)
            })
            .map_err(|error| format!("team member read failed: {error}"))?;
        let mut cancelled = 0usize;
        for member in members {
            if !self.root_directory().is_loaded(member.head_session_id.as_str()) {
                continue;
            }
            self.dispatch_session_command(
                member.head_session_id.as_str(),
                crate::actors::InternalSessionCommand::CancelTurn { turn_id: None },
            )
            .await
            .map_err(|error| error.to_string())?;
            cancelled += 1;
        }
        Ok(cancelled)
    }

    #[doc(hidden)]
    pub async fn delete_team(&self, team_id: &str) -> Result<usize, String> {
        let cancelled = self.stop_team(team_id).await?;
        let heads: Vec<String> = self
            .owners
            .db()
            .read_blocking({
                let owned = team_id.to_string();
                move |conn| {
                    Ok::<Vec<String>, qaqh_session::db::DbError>(
                        dbteam::member_list(conn, &owned)?
                            .into_iter()
                            .map(|member| member.head_session_id)
                            .collect(),
                    )
                }
            })
            .map_err(|error| format!("team member read failed: {error}"))?;
        self.owners
            .db()
            .write_blocking({
                let owned = team_id.to_string();
                move |conn| {
                    dbteam::team_delete(conn, &owned)?;
                    Ok::<_, qaqh_session::db::DbError>(())
                }
            })
            .map_err(|error| format!("team delete failed: {error}"))?;
        for head in heads {
            let tree_key = head.clone();
            let _ = self
                .root_directory()
                .with_tree(&tree_key, move |registry| {
                    registry.forget_team_at_head(&head);
                    Ok::<(), crate::error::QaqhError>(())
                });
        }
        Ok(cancelled)
    }

    fn caller_context(&self, caller_session_id: &str) -> Result<CallerContext, String> {
        let (identity, lead) = self
            .root_directory()
            .with_tree(caller_session_id, |registry| {
                let identity = registry.ensure_team_membership(caller_session_id)?;
                let lead = registry
                    .teams
                    .lead_of_team(&identity.team_id)
                    .cloned()
                    .unwrap_or_else(|| identity.clone());
                Ok::<_, crate::error::QaqhError>((identity, lead))
            })?
            .map_err(|error| error.to_string())?;
        Ok(CallerContext {
            team_id: identity.team_id,
            actor_member_id: identity.member_id,
            actor_session_id: identity.head_session_id.clone(),
            lead_member_id: lead.member_id,
            lead_head_session_id: lead.head_session_id,
        })
    }
    fn task_get(&self, caller_session_id: &str, task_id: &str) -> Result<TaskBoardTask, String> {
        let caller = self.caller_context(caller_session_id)?;
        let root = caller.team_id.clone();
        let rows = self
            .owners
            .db()
            .read_blocking(move |conn| dbteam::task_list(conn, &root, None))
            .map_err(|error| format!("task read failed: {error}"))?;

        task_dtos(&rows)
            .into_iter()
            .find(|task| task.task_id == task_id)
            .ok_or_else(|| format!("task not found: {task_id}"))
    }

    #[doc(hidden)]
    pub fn task_board_snapshot(
        &self,
        caller_session_id: &str,
    ) -> Result<RuntimeTaskBoardSnapshot, String> {
        let caller = self.caller_context(caller_session_id)?;
        let root_for_snapshot = caller.team_id.clone();
        let tasks = self
            .owners
            .db()
            .read_blocking(move |conn| dbteam::task_list(conn, &caller.team_id, None))
            .map_err(|error| format!("task board snapshot failed: {error}"))?;
        Ok(RuntimeTaskBoardSnapshot {
            team_id: Some(root_for_snapshot),
            revision: 0,
            last_fact_seq: 0,
            tasks: task_dtos(&tasks),
        })
    }

    #[doc(hidden)]

    pub fn agent_residency_loaded(&self, session_id: &str) -> Result<bool, String> {

        Ok(self.root_directory().is_loaded(session_id))

    }

}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct RuntimeTaskBoardSnapshot {
    pub team_id: Option<String>,
    pub revision: u64,
    pub last_fact_seq: u64,
    pub tasks: Vec<TaskBoardTask>,
}

fn task_to_dto(task: &dbteam::TeamTaskRow) -> TaskBoardTask {
TaskBoardTask {
    task_id: task.task_id.clone(),
    title: task.title.clone(),
    state: task.state.clone(),
    owner: task.owner_member_id.clone(),
    created_by: task.created_by.clone(),
    claim_epoch: task.claim_epoch.max(0) as u64,
    depends_on: task.depends_on.clone(),
    artifacts: task
        .artifacts
        .iter()
        .map(|(content_id, media_type, added_at_ms)| TaskBoardArtifact {
            content_id: format!("sha256:{content_id}"),
            media_type: media_type.clone(),
            added_at_ms: *added_at_ms,
        })
        .collect(),
    acceptance: task.acceptance.clone(),
    write_scopes: task.write_scopes.clone(),
    ready: false,
    write_scope_warnings: Vec::new(),
    result_ref: task.result_ref.clone(),
    created_at_ms: task.created_at_ms,
    updated_at_ms: task.updated_at_ms,
}
}

fn task_dtos(rows: &[dbteam::TeamTaskRow]) -> Vec<TaskBoardTask> {
let dtos: Vec<TaskBoardTask> = rows.iter().map(task_to_dto).collect();
let readonly: Vec<TaskBoardTask> = dtos.clone();
let board: Vec<&TaskBoardTask> = readonly.iter().collect();
let index: std::collections::HashMap<String, &TaskBoardTask> =
    readonly.iter().map(|task| (task.task_id.clone(), task)).collect();
let mut dtos = dtos;
for (position, dto) in dtos.iter_mut().enumerate() {
    let view = &readonly[position];
    dto.ready = qaqh_subagent::task_is_ready(view, &index);
    dto.write_scope_warnings = qaqh_subagent::write_scope_warnings(view, &board);
}
dtos
}

fn normalize_task_state_filter(state: &str) -> Result<String, String> {
    match state.trim().to_ascii_lowercase().as_str() {
        "open" | "claimed" | "completed" | "closed" => Ok(state.trim().to_ascii_lowercase()),
        "cancelled" | "canceled" => Ok("cancelled".to_string()),
        other => Err(format!("unknown task state {other:?}")),
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn unix_ms() -> i64 {
    (nanos() / 1_000_000) as i64
}

fn canonical_content_ref(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let hex = raw.strip_prefix("sha256:").unwrap_or(raw);
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!(
            "content ref {raw:?} must be a 64-hex sha256 content id"
        ));
    }
    Ok(format!("sha256:{}", hex.to_ascii_lowercase()))
}
