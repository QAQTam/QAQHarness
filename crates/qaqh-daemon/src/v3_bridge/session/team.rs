use qaqh_core_vocab::{ContentRef, SessionId};
use qaqh_ringing_runtime::RingingHub;
use qaqh_ringing_v3::{
    RpcError, TaskState, TaskView, TeamAgentResidency, TeamAgentSnapshot, TeamAgentStatus,
    TeamInboxSummary, TeamOverview, TeamSnapshot,
};

use super::super::{RealBackend, internal};
use crate::v3_server::state::ServerState;

pub(super) async fn team(
    backend: &RealBackend,
    session_id: SessionId,
) -> Result<TeamOverview, RpcError> {
    let service = backend.service.clone();
    let raw = session_id.as_str().to_string();
    // 团队总览是纯 SQLite 读叶子（血缘/花名/投递记录/任务板）：就地阻塞池。
    let (children, names, envelopes, tasks) = tokio::task::spawn_blocking({
        let raw = raw.clone();
        move || {
            let children = service
                .owners()
                .session_children(&raw)
                .map_err(|error| error.to_string())?;
            let names = service
                .owners()
                .db()
                .read_blocking(qaqh_session::db::view::spawn_names)
                .map_err(|error| error.to_string())?;
            let mut ids = vec![raw.clone()];
            ids.extend(children.iter().cloned());
            let envelopes = service
                .owners()
                .db()
                .read_blocking(|conn| {
                    qaqh_session::db::view::inter_agent_deliveries(conn, &ids, 64)
                })
                .map_err(|error| error.to_string())?;
            let tasks = service
                .task_board_snapshot(&raw)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((children, names, envelopes, tasks))
        }
    })
    .await
    .map_err(|error| internal(format!("team overview task: {error}")))?
    .map_err(internal)?;
    let mut agents = vec![team_agent(backend, &session_id, "/root", None, None).await?];
    for child in children {
        let child = SessionId::new(child).map_err(|error| internal(error.to_string()))?;
        let path = format!("/root/{child}");
        agents.push(
            team_agent(
                backend,
                &child,
                &path,
                Some("/root"),
                names.get(child.as_str()),
            )
            .await?,
        );
    }
    let mut unread_messages = Vec::with_capacity(envelopes.len());
    for view in envelopes {
        unread_messages.push(TeamInboxSummary {
            message_id: view.message_id,
            author: actor_signature(&view.author)?,
            recipient: actor_signature(&view.recipient)?,
            task_id: view.task_id,
            // v4.10 P5-1:V3 持久事实(`BlockView.inter_agent`)不带投递类别;
            // 进 canonical inbox 的消息按 ADR-0014 mailbox 语义统一记 queue。
            delivery: "queue".to_string(),
            created_at_ms: view.created_at_ms.max(0) as i64,
        });
    }
    let mut task_views = Vec::with_capacity(tasks.tasks.len());
    for task in tasks.tasks {
        // 任务行引用是 `sha256:<hex>` 规范 id;V3 视图按引用出线,消费端经
        // blob 通道按需读取(解析规则同 stored_ref)。
        let result_ref = match task.result_ref.as_deref() {
            Some(value) => Some(stored_ref(&backend.hub, &backend.state, &raw, value).await?),
            None => None,
        };
        task_views.push(TaskView {
            task_id: task.task_id,
            title: task.title,
            description_ref: None,
            state: task_state(&task.state)?,
            owner: task.owner,
            claim_epoch: task.claim_epoch,
            depends_on: task.depends_on,
            artifacts: task
                .artifacts
                .into_iter()
                .map(|artifact| artifact.content_id)
                .collect(),
            acceptance: task.acceptance,
            write_scopes: task.write_scopes,
            ready: task.ready,
            write_scope_warnings: task.write_scope_warnings,
            result_ref,
            created_by: "/root".to_string(),
            created_at_ms: task.created_at_ms,
            updated_at_ms: task.updated_at_ms,
        });
    }
    Ok(TeamOverview {
        session_id: session_id.clone(),
        team: TeamSnapshot {
            root_session_id: Some(session_id.clone()),
            agents,
            unread_messages,
            revision: tasks.revision,
            last_fact_seq: tasks.last_fact_seq,
        },
        tasks: qaqh_ringing_v3::TaskBoardSnapshot {
            team_id: tasks.team_id,
            revision: tasks.revision,
            last_fact_seq: tasks.last_fact_seq,
            tasks: task_views,
        },
    })
}

/// DB 行状态词 → V3 任务状态(`closed` 与 `cancelled` 同律折叠,与契约时代
/// 的出线映射逐字一致)。
fn task_state(state: &str) -> Result<TaskState, RpcError> {
    match state.trim().to_ascii_lowercase().as_str() {
        "open" => Ok(TaskState::Open),
        "claimed" => Ok(TaskState::Claimed),
        "completed" => Ok(TaskState::Completed),
        "closed" | "cancelled" | "canceled" => Ok(TaskState::Cancelled),
        other => Err(internal(format!("unknown task state {other:?}"))),
    }
}

/// 存储引用解析:`sha256:<hex>` → hub 内容读取 → 小文本内联 / 大内容 Blob
/// (原契约 `ContentValue::Ref` 出线路径,v4.10 P5-4 直取规范 id)。
async fn stored_ref(
    hub: &RingingHub,
    state: &ServerState,
    session_id: &str,
    value: &str,
) -> Result<ContentRef, RpcError> {
    let hash_str = value.trim();
    let bare = hash_str.strip_prefix("sha256:").unwrap_or(hash_str);
    let entry = hub
        .get_content_async(session_id, bare)
        .await
        .map_err(|error| internal(format!("content ref missing: {hash_str}: {error}")))?
        .ok_or_else(|| internal(format!("content ref missing: {hash_str}")))?;
    let hash = qaqh_core_vocab::ContentHash::from_hex(bare)
        .map_err(|error| internal(format!("content ref hash {hash_str}: {error}")))?;
    let len = entry.bytes.len() as u64;
    if !entry.truncated
        && entry.bytes.len() <= state.config.inline_budget_bytes
        && is_text_media_type(&entry.media_type)
        && let Ok(text) = String::from_utf8(entry.bytes)
    {
        return Ok(ContentRef::Inline { text });
    }
    Ok(ContentRef::Blob { hash, len })
}

fn is_text_media_type(media_type: &str) -> bool {
    let base = media_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    base.is_empty()
        || base.starts_with("text/")
        || matches!(
            base.as_str(),
            "application/json" | "application/xml" | "application/javascript"
        )
}

/// inter-agent 署名校验（ADR-0014 判别公理）：绝对路径以 `/` 开头，session id
/// 含 `-` 且不以 `/` 开头，两集不相交；损坏署名按错误上报，不得静默跳过。
fn actor_signature(signature: &str) -> Result<String, RpcError> {
    if let Some(path) = signature.strip_prefix('/') {
        let absolute = format!("/{path}");
        qaqh_core_vocab::AgentPath::parse(&absolute)
            .map(|path| path.as_str().to_string())
            .map_err(|error| internal(format!("corrupt inter-agent path: {error}")))
    } else if signature.contains('-') {
        SessionId::new(signature)
            .map(|id| id.as_str().to_string())
            .map_err(|error| internal(format!("corrupt inter-agent session id: {error}")))
    } else {
        Err(internal("corrupt inter-agent signature"))
    }
}

async fn team_agent(
    backend: &RealBackend,
    id: &SessionId,
    path: &str,
    parent: Option<&str>,
    nickname: Option<&String>,
) -> Result<TeamAgentSnapshot, RpcError> {
    let service = backend.service.clone();
    let raw = id.as_str().to_string();
    // 运行态是 owner 业务库直读（纯 SQLite 叶子）：就地阻塞池。
    let (status, loaded) = tokio::task::spawn_blocking(move || {
        let status = match service
            .owners()
            .session_run_state(&raw)
            .map_err(|error| error.to_string())?
        {
            qaqh_session::owner::SessionRunState::Running => TeamAgentStatus::Running,
            qaqh_session::owner::SessionRunState::Waiting => TeamAgentStatus::WaitingUser,
            qaqh_session::owner::SessionRunState::Cancelling => TeamAgentStatus::Running,
            qaqh_session::owner::SessionRunState::Idle => TeamAgentStatus::Idle,
            qaqh_session::owner::SessionRunState::NeverStarted => TeamAgentStatus::PendingInit,
        };
        Ok::<_, String>((
            status,
            service
                .agent_residency_loaded(&raw)
                .map_err(|error| error.to_string())?,
        ))
    })
    .await
    .map_err(|error| internal(format!("team agent status task: {error}")))?
    .map_err(internal)?;
    Ok(TeamAgentSnapshot {
        agent_id: id.clone(),
        agent_path: path.into(),
        nickname: nickname.cloned(),
        status,
        residency: if loaded {
            TeamAgentResidency::Loaded
        } else {
            TeamAgentResidency::Unloaded
        },
        parent_agent_path: parent.map(str::to_string),
    })
}
