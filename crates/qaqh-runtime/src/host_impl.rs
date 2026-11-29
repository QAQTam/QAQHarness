//! `SubagentHost` 的进程内实现（Knife-1 step-2 收尾）。
//!
//! 主 session 与子代理 loop 均作为 daemon 线程内 in-process actor 运行
//! （PR #17/#19/#21），`spawn_subagent` 工具 handler 也在 daemon 进程内
//! 执行——此前它经 daemon HTTP/SSE 回连自己，属于多余的进程内回环。
//!
//! 本模块让 `QaqhService` 直接实现 [`qaqh_subagent::SubagentHost`]：
//! 工具 handler 通过该宿主句柄直达进程内 `AgentRegistry` + `RingingHub`，
//! 不再建立 HTTP/SSE 连接。事件订阅直接走 hub 进程内 broadcast。

use std::time::{Duration, Instant};

use qaqh_agent_runtime::session_input::{InterAgentDelivery, InterAgentEnvelope};
use qaqh_ringing_v3::InputPurpose;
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

/// 调用方上下文:root 会话 + actor 标识(team/board 写路径共用)。
struct CallerContext {
    root_session_id: String,
    actor_path: String,
    actor_session_id: String,
}

impl QaqhService {
    /// Count queued messages from `author` to `recipient` in the target's
    /// canonical mailbox.
    ///
    /// This is the authoritative in-flight signal for the Phase 3 message
    /// quota: an inter-agent envelope is in-flight until the matching
    /// `InputAccepted` is committed. The target log is read on demand because
    /// sends are a tool-call path, not a hot loop.
    /// v4.10 P5-3：目标可能在另一棵根树——按目标会话路由到其树访客读
    /// `pending_inputs`（树锁内纯内存，跨树各持各锁）。
    fn count_in_flight_messages(
        &self,
        target_session_id: &str,
        _author: &str,
        _recipient: &str,
    ) -> Result<u64, String> {
        // 进程内无第二份 mailbox:排队输入本身就是 in-flight(配额是安全阀,
        // 不区分 author 的近似计数)。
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
            } = request;
            // BUG-2026-09-13-24 + BETA-01：子代理也先分配 canonical identity，
            // 目录名与 `child_session_id` 必须是同一个 UUID。身份分配与 spawn
            // 都在目标树 RootActor 内执行（v4.10 P5-3 SpawnSubagent 消息）。
            let spawned = self
                .root_directory()
                .spawn_subagent(
                    parent_session_id,
                    requested_name,
                    tools,
                    selection,
                    workspace,
                    fork,
                )
                .await
                .map_err(|error| error.to_string())?;
            let session_id = spawned.child_session_id.as_str().to_string();
            log::info!(
                "[SUBAGENT-HOST] spawned subagent seed={session_id} path={} tools={}",
                spawned.child_agent_path,
                tools.len()
            );
            Ok(SpawnedSubagent {
                session_id,
                child_session_id: spawned.child_session_id.as_str().to_string(),
                parent_agent_path: spawned.parent_agent_path.as_str().to_string(),
                child_agent_path: spawned.child_agent_path.as_str().to_string(),
            })
        })
    }

    fn list_agents<'a>(
        &'a self,
        caller_session_id: &'a str,
        path_prefix: &'a str,
    ) -> HostFuture<'a, Result<Vec<ListedAgent>, String>> {
        Box::pin(async move {
            // 调用方树访客：catalog/residency 是调用方树的内存态（跨树各自在册）。
            self.root_directory()
                .with_tree(caller_session_id, |registry| {
                    registry.list_agents_with_state_for_caller(caller_session_id, path_prefix)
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
            // ADR-0014：caller/target 解析走调用方树访客（跨 root UUID 目标由
            // DB 血缘投影，与旧中央注册表同语义）。
            let (caller, target) = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    let target =
                        registry.resolve_agent_for_caller(request.caller_session_id, request.target)?;
                    let caller = registry
                        .agent_metadata(request.caller_session_id)
                        .ok_or_else(|| {
                            format!(
                                "caller agent metadata missing for {}",
                                request.caller_session_id
                            )
                        })?;
                    Ok((caller, target))
                })?
                .map_err(|error: String| error.to_string())?;
            if caller.agent_id == target.agent_id {
                return Err("cannot send an agent message to self".to_string());
            }
            // ADR-0014：root 路径特权退役——跨会话聊天对任意会话开放；活动
            // 回合的保护由 loop 的忙则入队语义表达，配额阀 below 不变。

            // Phase 3 quota: in-flight is derived from the target's canonical
            // mailbox; outbound attempts are a runtime safety-valve counter.
            let in_flight = self.count_in_flight_messages(
                target.agent_id.as_str(),
                caller.agent_path.as_str(),
                target.agent_path.as_str(),
            )?;
            {
                let caller_root = caller.root_session_id.as_str().to_string();
                let author_path = caller.agent_path.as_str().to_string();
                self.root_directory()
                    .with_tree(&caller_root, |registry| {
                        registry.admit_outbound_message(&caller_root, &author_path, in_flight)
                    })?
                    .map_err(|error| error.to_string())?;
            }

            let message_id = format!("msg_{}", crate::generate_ulid());
            // ADR-0014：跨 root 投递以 session id 署名（path 的 namespace 是
            // root 相对的，跨 root 会歧义）；同 root 保持 path 署名。
            let cross_root = caller.root_session_id != target.root_session_id;
            // v4.10 P5-1:subagent 宿主面 delivery 已本地化;命令层信封仍走契约
            // 词表(逐变体搬运,P5-4 随契约面拆除)。
            let command_delivery = match request.delivery {
                qaqh_subagent::InterAgentDelivery::Queue => {
                    InterAgentDelivery::Queue
                }
                qaqh_subagent::InterAgentDelivery::Trigger => {
                    InterAgentDelivery::Trigger
                }
                qaqh_subagent::InterAgentDelivery::Steer => {
                    InterAgentDelivery::Steer
                }
                qaqh_subagent::InterAgentDelivery::Interject => {
                    InterAgentDelivery::Interject
                }
                qaqh_subagent::InterAgentDelivery::Interrupt => {
                    InterAgentDelivery::Interrupt
                }
            };
            let envelope = InterAgentEnvelope {
                message_id: message_id.clone(),
                root_session_id: target.root_session_id.as_str().to_string(),
                author: if cross_root {
                    caller.agent_id.as_str().to_string()
                } else {
                    caller.agent_path.as_str().to_string()
                },
                recipient: if cross_root {
                    target.agent_id.as_str().to_string()
                } else {
                    target.agent_path.as_str().to_string()
                },
                other_recipients: vec![],
                task_id: None,
                reply_to: None,
                causation_id: None,
                delivery: command_delivery,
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
                    target.agent_id.as_str(),
                    crate::actors::InternalSessionCommand::SendInput(
                        qaqh_agent_runtime::session_input::SessionTurnInput {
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
                recipient: target.agent_path.as_str().to_string(),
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
                // ADR-0033：wait 单语义（只等目标终态）。mailbox 水位模式与其
                // 50ms 内存轮询退役——消息到达由回合边界合流承载，无需显式等待。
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
            // v4.10 P5-3：caller/target 解析 + 在册判定走调用方树访客；投递经
            // 目标树 SendRinging 消息。
            let (target, previous_status) = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    let caller = registry
                        .list_agents_for_caller(request.caller_session_id, "/root")?
                        .into_iter()
                        .find(|agent| agent.agent_id.as_str() == request.caller_session_id)
                        .ok_or_else(|| {
                            format!(
                                "caller agent metadata missing for {}",
                                request.caller_session_id
                            )
                        })?;
                    let target =
                        registry.resolve_agent_for_caller(request.caller_session_id, request.target)?;
                    if caller.agent_id == target.agent_id {
                        return Err("cannot interrupt self".to_string());
                    }
                    if target.agent_path.is_root() {
                        return Err("cannot interrupt the root agent".to_string());
                    }

                    let target_id = target.agent_id.as_str();
                    if !registry.is_running(target_id) {
                        return Ok((
                            target,
                            Some("unloaded".to_string()),
                        ));
                    }
                    let previous_status = registry
                        .activity(target_id)
                        .map(|activity| match activity.state {
                            qaqh_core_vocab::ActivityState::Idle => "idle",
                            qaqh_core_vocab::ActivityState::Running => "running",
                            qaqh_core_vocab::ActivityState::WaitingUser => "waiting_user",
                            qaqh_core_vocab::ActivityState::Cancelling => "cancelling",
                        })
                        .unwrap_or("running")
                        .to_string();
                    Ok((target, Some(previous_status)))
                })?
                .map_err(|error| error.to_string())?;

            let target_id = target.agent_id.as_str();
            let Some(previous_status) = previous_status else {
                unreachable!("interrupt resolution always yields a status");
            };
            if previous_status == "unloaded" {
                return Ok(InterruptedAgent {
                    recipient: target.agent_path.as_str().to_string(),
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
                recipient: target.agent_path.as_str().to_string(),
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
        // ADR-0033 切片B:write_scopes 归一化 + 去重;advisory,只拒绝垃圾不阻止。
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
                if dbteam::task_count(&tx, &caller.root_session_id)? >= MAX_TASKS_PER_ROOT as i64 {
                    return Err(qaqh_session::db::DbError::Corrupt(format!(
                        "task board limit {MAX_TASKS_PER_ROOT} reached for this root tree"
                    )));
                }
                if let Some(content_id) = description_content_id.as_deref()
                    && !qaqh_session::db::copy_session_content(
                        &tx,
                        &caller.actor_session_id,
                        &caller.root_session_id,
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
                        root_session_id: &caller.root_session_id,
                        title: &title,
                        description_ref: description_content_id.as_deref(),
                        write_scopes: &write_scopes,
                        created_by: &caller.actor_path,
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
                        &caller.root_session_id,
                        &closure_task_id,
                        &caller.actor_path,
                        &caller.actor_session_id,
                        now,
                    ),
                    TaskClaimAction::Release => dbteam::task_release(
                        conn,
                        &caller.root_session_id,
                        &closure_task_id,
                        &caller.actor_path,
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
        // ADR-0033 切片B:reassign 仅根(agent id == root id),目标经注册器解析
        // 成 path+session id 双轨落库(与 claim 同构)。
        let (reassign_path, reassign_session_id) = if action == TaskUpdateAction::Reassign {
            if caller.actor_session_id != caller.root_session_id {
                return Err("task reassign is root-only; ask the root agent".to_string());
            }
            let owner = request
                .owner
                .ok_or_else(|| "task_update reassign requires owner".to_string())?;
            let target = self
                .root_directory()
                .with_tree(request.caller_session_id, |registry| {
                    registry.resolve_agent_for_caller(request.caller_session_id, owner)
                })?
                .map_err(|error| error.to_string())?;
            (
                target.agent_path.as_str().to_string(),
                target.agent_id.as_str().to_string(),
            )
        } else {
            (String::new(), String::new())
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
                        &caller.root_session_id,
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
                        &caller.root_session_id,
                        &closure_task_id,
                        &content_id,
                        &media_type,
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)?;
                    if !qaqh_session::db::copy_session_content(
                        &tx,
                        &caller.actor_session_id,
                        &caller.root_session_id,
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
                        &caller.root_session_id,
                        &closure_task_id,
                        &items_json,
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)
                }
                TaskUpdateAction::Reassign => dbteam::task_reassign(
                    conn,
                    &caller.root_session_id,
                    &closure_task_id,
                    &reassign_path,
                    &reassign_session_id,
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
                        &caller.root_session_id,
                        &closure_task_id,
                        &caller.actor_path,
                        result_ref.as_deref(),
                        now,
                    )
                    .map_err(qaqh_session::db::DbError::Corrupt)?;
                    if let Some(result_ref) = result_ref.as_deref() {
                        let content_id = result_ref.strip_prefix("sha256:").unwrap_or(result_ref);
                        if !qaqh_session::db::copy_session_content(
                            &tx,
                            &caller.actor_session_id,
                            &caller.root_session_id,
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
                    dbteam::task_close(conn, &caller.root_session_id, &closure_task_id, now)
                        .map_err(qaqh_session::db::DbError::Corrupt)
                }
                TaskCloseAction::Cancel => dbteam::task_cancel(
                    conn,
                    &caller.root_session_id,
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
        let root = caller.root_session_id.clone();
        let rows = self
            .owners
            .db()
            .read_blocking(move |conn| {
                dbteam::task_list(conn, &root, state_filter.as_deref())
            })
            .map_err(|error| format!("task_list failed: {error}"))?;
        let mut tasks = task_dtos(&rows);
        if let Some(owner) = request.owner {
            tasks.retain(|task| {
                task.owner.as_deref() == Some(owner)
                    || task.owner_session_id.as_deref() == Some(owner)
            });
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
    /// Wait until every target session's canonical run state is settled.
    ///
    /// ADR-0014：终态判据 = 会话运行态（无活动回合且非 never-started），
    /// 并叠加内存在飞面：`send_input` 同步置内存活动槽、`PersistStartTurn`
    /// 经驱动器异步落库，DB 的 Idle 存在落库空窗——单看 DB 会在刚触发
    /// （尤其已有回合史的子代理）时假醒。`wait_agent(targets=...)` 路径；
    /// root 等无回合会话永不满足判据，调用返回 `TimedOut`。
    async fn wait_for_agent_outcomes(
        &self,
        caller_session_id: &str,
        timeout: std::time::Duration,
        should_cancel: &(dyn Fn() -> bool + Sync),
        targets: &[String],
    ) -> Result<WaitAgentOutcome, String> {
        let agent_ids = {
            let caller_session = caller_session_id.to_string();
            let targets_owned: Vec<String> = targets.to_vec();
            self.root_directory()
                .with_tree(&caller_session, |registry| {
                    let mut ids = Vec::with_capacity(targets_owned.len());
                    for target in &targets_owned {
                        ids.push(
                            registry
                                .resolve_agent_for_caller(&caller_session, target)?
                                .agent_id
                                .as_str()
                                .to_string(),
                        );
                    }
                    Ok::<Vec<String>, crate::error::QaqhError>(ids)
                })?
                .map_err(|error| error.to_string())?
        };
        let deadline = Instant::now() + timeout;
        loop {
            if should_cancel() {
                return Ok(WaitAgentOutcome::Cancelled);
            }
            let all_finished = agent_ids.iter().all(|id| {
                matches!(
                    self.owners.session_run_state(id),
                    Ok(qaqh_session::owner::SessionRunState::Idle)
                ) && !self
                    .root_directory()
                    .with_tree_read(id, |registry| registry.session_inflight(id))
                    // 无树 = 无在驻 loop = 无在飞;Err 只出现在该形态。
                    .unwrap_or(false)
            });
            if all_finished {
                return Ok(WaitAgentOutcome::Settled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(WaitAgentOutcome::TimedOut);
            }
            // v4.12 P6-3：等待面已全异步——`thread::sleep` 会钉死 Tokio
            // worker（单线程测试 runtime 直接死锁），改 `tokio::time::sleep`。
            tokio::time::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(25)),
            )
            .await;
        }
    }

    fn caller_context(&self, caller_session_id: &str) -> Result<CallerContext, String> {
        let caller = self
            .root_directory()
            .with_tree_read(caller_session_id, |registry| {
                registry.agent_metadata(caller_session_id)
            })?
            .ok_or_else(|| format!("caller agent metadata missing for {caller_session_id}"))?;
        Ok(CallerContext {
            root_session_id: caller.root_session_id.as_str().to_string(),
            actor_path: caller.agent_path.as_str().to_string(),
            actor_session_id: caller.agent_id.as_str().to_string(),
        })
    }

    fn task_get(&self, caller_session_id: &str, task_id: &str) -> Result<TaskBoardTask, String> {
        let caller = self.caller_context(caller_session_id)?;
        let root = caller.root_session_id.clone();
        let rows = self
            .owners
            .db()
            .read_blocking(move |conn| dbteam::task_list(conn, &root, None))
            .map_err(|error| format!("task read failed: {error}"))?;
        // ADR-0033 切片B:ready/warnings 是全板派生值,单任务读取也走整板投影。
        task_dtos(&rows)
            .into_iter()
            .find(|task| task.task_id == task_id)
            .ok_or_else(|| format!("task not found: {task_id}"))
    }

    /// Snapshot the caller's root task board for the daemon team endpoint.
    #[doc(hidden)]
    pub fn task_board_snapshot(
        &self,
        caller_session_id: &str,
    ) -> Result<RuntimeTaskBoardSnapshot, String> {
        let caller = self.caller_context(caller_session_id)?;
        let root_for_snapshot = caller.root_session_id.clone();
        let tasks = self
            .owners
            .db()
            .read_blocking(move |conn| dbteam::task_list(conn, &caller.root_session_id, None))
            .map_err(|error| format!("task board snapshot failed: {error}"))?;
        Ok(RuntimeTaskBoardSnapshot {
            team_id: Some(root_for_snapshot),
            revision: 0,
            last_fact_seq: 0,
            tasks: task_dtos(&tasks),
        })
    }

    /// ADR-0033:daemon /team 花名册 residency 诚实化入口。

    #[doc(hidden)]

    pub fn agent_residency_loaded(&self, session_id: &str) -> Result<bool, String> {

        Ok(self.root_directory().is_loaded(session_id))

    }


}

/// 任务板快照（daemon team 端点读模型）：runtime 自有形状，任务行直接携带
/// [`TaskBoardTask`]（qaqh-subagent 宿主 DTO），V3 视图与 stored-ref 解析在
/// v3_bridge 出线时逐字段直填（v4.10 P5-4 契约清零）。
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
    owner: task.owner_path.clone(),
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
    owner_session_id: task.owner_session_id.clone(),
    result_ref: task.result_ref.clone(),
    created_at_ms: task.created_at_ms,
    updated_at_ms: task.updated_at_ms,
}
}

/// ADR-0033 切片B:整板投影——ready 与 write-scope 警告是全板派生值,
/// 单独行推不出来。先建只读视图再回填,规避借用冲突。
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

/// 任务状态过滤串校验/归一（原契约 TaskState 枚举往返的等价直替：DB 层按
/// 小写词表过滤，`canceled` 视作历史拼写别名）。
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
