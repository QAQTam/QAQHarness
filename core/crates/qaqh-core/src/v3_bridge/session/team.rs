use qaqh_protocol::{ContentRef, InteractionPolicy, MemberBackend, SessionId};
use qaqh_session::RingingHub;
use qaqh_protocol::{
    RpcError, TaskState, TaskView, TeamAgentResidency, TeamAgentStatus, TeamInboxSummary,
    TeamOverview, TeamSnapshot, TeammateView,
};

use super::super::{RealBackend, internal};
use crate::v3_server::state::ServerState;

pub(super) async fn team(
    backend: &RealBackend,
    session_id: SessionId,
) -> Result<TeamOverview, RpcError> {
    let service = backend.service.clone();
    let raw = session_id.as_str().to_string();

    let (members, envelopes, tasks) = tokio::task::spawn_blocking({
        let raw = raw.clone();
        let service = service.clone();
        move || {
            let members = service
                .owners()
                .db()
                .read_blocking(|conn| {
                    let Some(member) =
                        qaqh_session::db::team::member_by_head_session(conn, &raw)?
                    else {
                        return Ok::<Vec<_>, qaqh_session::db::DbError>(Vec::new());
                    };
                    qaqh_session::db::team::member_list(conn, &member.team_id)
                        .map_err(qaqh_session::db::DbError::from)
                })
                .map_err(|error| error.to_string())?;
            if members.is_empty() {
                return Ok::<
                    (
                        Vec<qaqh_session::db::team::TeamMemberRow>,
                        Vec<qaqh_protocol::InterAgentView>,
                        Option<(String, qaqh_engine::RuntimeTaskBoardSnapshot)>,
                    ),
                    String,
                >((Vec::new(), Vec::new(), None));
            }
            let team_id = members[0].team_id.clone();
            let mut ids: Vec<String> = members
                .iter()
                .map(|member| member.head_session_id.clone())
                .collect();
            ids.push(raw.clone());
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
            Ok((members, envelopes, Some((team_id, tasks))))
        }
    })
    .await
    .map_err(|error| internal(format!("team overview task: {error}")))?
    .map_err(internal)?;
    let Some((team_id, tasks)) = tasks else {
        return Ok(TeamOverview {
            session_id: session_id.clone(),
            team: TeamSnapshot {
                team_id: None,
                members: Vec::new(),
                unread_messages: Vec::new(),
                revision: 0,
                last_fact_seq: 0,
            },
            tasks: qaqh_protocol::TaskBoardSnapshot {
                team_id: None,
                revision: 0,
                last_fact_seq: 0,
                tasks: Vec::new(),
            },
        });
    };
    let mut teammates = Vec::with_capacity(members.len());
    for member in &members {
        let head = member.head_session_id.clone();
        let (status, loaded) = {
            let service = service.clone();
            tokio::task::spawn_blocking(move || {
                let status = match service
                    .owners()
                    .session_run_state(&head)
                    .map_err(|error| error.to_string())?
                {
                    qaqh_session::owner::SessionRunState::Running => TeamAgentStatus::Running,
                    qaqh_session::owner::SessionRunState::Waiting => TeamAgentStatus::WaitingUser,
                    qaqh_session::owner::SessionRunState::Cancelling => TeamAgentStatus::Running,
                    qaqh_session::owner::SessionRunState::Idle => TeamAgentStatus::Idle,
                    qaqh_session::owner::SessionRunState::NeverStarted => {
                        TeamAgentStatus::PendingInit
                    }
                };
                Ok::<_, String>((
                    status,
                    service
                        .agent_residency_loaded(&head)
                        .map_err(|error| error.to_string())?,
                ))
            })
            .await
            .map_err(|error| internal(format!("team member status task: {error}")))?
            .map_err(internal)?
        };
        teammates.push(TeammateView {
            team_id: team_id.clone(),
            member_id: member.member_id.clone(),
            name: member.name.clone(),
            role: member.role.clone(),
            interaction_policy: policy_from_db(&member.interaction_policy)?,
            backend: MemberBackend::NativeSession,
            head_session_id: SessionId::new(member.head_session_id.clone())
                .map_err(|error| internal(error.to_string()))?,
            reply_to_member_id: member.reply_to_member_id.clone(),
            status,
            residency: if loaded {
                TeamAgentResidency::Loaded
            } else {
                TeamAgentResidency::Unloaded
            },
        });
    }
    let mut unread_messages = Vec::with_capacity(envelopes.len());
    for view in envelopes {
        unread_messages.push(TeamInboxSummary {
            message_id: view.message_id,
            author: actor_signature(&view.author)?,
            recipient: actor_signature(&view.recipient)?,
            task_id: view.task_id,
            delivery: "queue".to_string(),
            created_at_ms: view.created_at_ms.max(0) as i64,
        });
    }
    let mut task_views = Vec::with_capacity(tasks.tasks.len());
    for task in tasks.tasks {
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
            created_by: task.created_by,
            created_at_ms: task.created_at_ms,
            updated_at_ms: task.updated_at_ms,
        });
    }
    Ok(TeamOverview {
        session_id: session_id.clone(),
        team: TeamSnapshot {
            team_id: Some(team_id.clone()),
            members: teammates,
            unread_messages,
            revision: tasks.revision,
            last_fact_seq: tasks.last_fact_seq,
        },
        tasks: qaqh_protocol::TaskBoardSnapshot {
            team_id: Some(team_id),
            revision: tasks.revision,
            last_fact_seq: tasks.last_fact_seq,
            tasks: task_views,
        },
    })
}

fn policy_from_db(raw: &str) -> Result<InteractionPolicy, RpcError> {
    match raw {
        qaqh_session::db::team::INTERACTION_POLICY_INTERACTIVE => {
            Ok(InteractionPolicy::Interactive)
        }
        qaqh_session::db::team::INTERACTION_POLICY_AUTONOMOUS_SANDBOX => {
            Ok(InteractionPolicy::AutonomousSandbox)
        }
        other => Err(internal(format!("unknown interaction policy {other:?}"))),
    }
}

fn task_state(state: &str) -> Result<TaskState, RpcError> {
    match state.trim().to_ascii_lowercase().as_str() {
        "open" => Ok(TaskState::Open),
        "claimed" => Ok(TaskState::Claimed),
        "completed" => Ok(TaskState::Completed),
        "closed" | "cancelled" | "canceled" => Ok(TaskState::Cancelled),
        other => Err(internal(format!("unknown task state {other:?}"))),
    }
}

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
    let hash = qaqh_protocol::ContentHash::from_hex(bare)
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

fn actor_signature(signature: &str) -> Result<String, RpcError> {
    if signature == "user" {
        return Ok(signature.to_string());
    }
    SessionId::new(signature)
        .map(|id| id.as_str().to_string())
        .map_err(|error| internal(format!("corrupt inter-agent signature: {error}")))
}
