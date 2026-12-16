use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema::{
    InitializeRequest, RequestPermissionRequest, RequestPermissionResponse, SessionNotification,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client, on_receive_notification, on_receive_request};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder, schema::SessionUpdate};
use qaqh_protocol::{AcpAgentView, AssistantBlockKind, InteractionId};
use qaqh_session::owner::SessionOwner;
use tokio::sync::oneshot;

mod bridge;
mod permission;

use bridge::{Projection, notification_matches, project_update};
use permission::{
    PendingPermissions, PermissionOptionMap, map_options, selected_response, to_interaction_view,
};

const AGY_ID: &str = "agy";
const AGY_DISPLAY_NAME: &str = "AGY (ACP)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAgentSpec {
    pub id: String,
    pub display_name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
}

pub fn detect_agents() -> Vec<AcpAgentView> {
    vec![AcpAgentView {
        id: AGY_ID.to_string(),
        display_name: AGY_DISPLAY_NAME.to_string(),
        available: which(AGY_ID).is_some(),
    }]
}

fn which(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if let Ok(metadata) = std::fs::metadata(&candidate) {
            if metadata.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if metadata.permissions().mode() & 0o111 != 0 {
                        return Some(candidate);
                    }
                }
                #[cfg(not(unix))]
                return Some(candidate);
            }
        }
    }
    None
}

type OwnerLookup = Arc<dyn Fn(&str) -> Option<Arc<SessionOwner>> + Send + Sync>;

struct AgentConnection {
    driver: tokio::task::JoinHandle<Result<(), agent_client_protocol::Error>>,
    connection: ConnectionTo<agent_client_protocol::Agent>,
}

impl AgentConnection {
    async fn start(spec: AcpAgentSpec, manager: Arc<AcpClientManager>) -> Result<Self, String> {
        let config = AcpAgentConfig::new(spec.command.clone()).args(spec.args.clone());
        let agent = AcpAgent::new(config);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let notify_manager = Arc::clone(&manager);
        let permission_manager = Arc::clone(&manager);
        let driver = tokio::spawn(async move {
            Client
                .v1()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        notify_manager.handle_notification(notification);
                        Ok::<_, agent_client_protocol::Error>(())
                    },
                    on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: RequestPermissionRequest, responder: Responder<RequestPermissionResponse>, _cx| {
                        let _ = permission_manager.handle_permission(request, responder).await;
                        Ok::<_, agent_client_protocol::Error>(())
                    },
                    on_receive_request!(),
                )
                .connect_with(agent, async move |connection| {
                    let _ = tx.send(connection.clone());
                    connection.terminated().await;
                    Ok::<_, agent_client_protocol::Error>(())
                })
                .await
        });
        let connection = rx
            .await
            .map_err(|_| format!("ACP Agent `{}` 连接提前关闭", spec.id))?;
        connection
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await
            .map_err(|error| format!("ACP Agent `{}` 握手失败：{error}", spec.id))?;
        Ok(Self { driver, connection })
    }
}

#[derive(Default)]
pub(crate) struct AcpClientManager {
    agents: Mutex<HashMap<String, AcpAgentSpec>>,
    connections: Mutex<HashMap<String, AgentConnection>>,
    pending_permissions: PendingPermissions,
    sessions: Mutex<HashMap<String, String>>,
    core_by_acp: Mutex<HashMap<String, String>>,
    permission_options: Mutex<HashMap<String, Vec<PermissionOptionMap>>>,
    owner_lookup: Mutex<Option<OwnerLookup>>,
}

impl AcpClientManager {
    pub(crate) fn new() -> Self {
        let mut agents = HashMap::new();
        if let Some(command) = which(AGY_ID) {
            agents.insert(
                AGY_ID.to_string(),
                AcpAgentSpec {
                    id: AGY_ID.to_string(),
                    display_name: AGY_DISPLAY_NAME.to_string(),
                    command,
                    args: vec!["acp".to_string()],
                },
            );
        }
        Self {
            agents: Mutex::new(agents),
            ..Default::default()
        }
    }

    pub(crate) fn set_owner_lookup(&self, lookup: OwnerLookup) {
        *self.owner_lookup.lock().unwrap_or_else(|e| e.into_inner()) = Some(lookup);
    }

    pub(crate) fn list_agents(&self) -> Vec<AcpAgentView> {
        detect_agents()
    }

    pub(crate) fn bind_session(&self, session_id: &str, acp_session_id: String) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.insert(session_id.to_string(), acp_session_id.clone());
        let mut reverse = self.core_by_acp.lock().unwrap_or_else(|e| e.into_inner());
        reverse.insert(acp_session_id, session_id.to_string());
    }

    pub(crate) fn acp_session_id(&self, session_id: &str) -> Option<String> {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .cloned()
    }

    fn core_session_for(&self, acp_session_id: &str) -> Option<String> {
        self.core_by_acp
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(acp_session_id)
            .cloned()
    }

    fn handle_notification(&self, notification: SessionNotification) {
        let acp_id = notification.session_id.to_string();
        let Some(core_id) = self.core_session_for(&acp_id) else {
            return;
        };
        if !notification_matches(&notification, &acp_id) {
            return;
        }
        let owner = {
            let lookup = self.owner_lookup.lock().unwrap_or_else(|e| e.into_inner());
            lookup.as_ref().and_then(|lookup| lookup(&core_id))
        };
        let Some(owner) = owner else {
            return;
        };
        let update: SessionUpdate = notification.update;
        match project_update(&update) {
            Projection::Answer(text) => emit_answer_delta(&owner, &acp_id, &text),
            Projection::Reasoning(text) => {
                if !text.is_empty() {
                    owner.message_delta(&acp_id, AssistantBlockKind::Reasoning, &text);
                }
            }
            Projection::Tool { summary, .. } | Projection::Notice(summary) => {
                emit_answer_delta(&owner, &acp_id, &summary);
            }
            Projection::Ignore => {}
        }
    }

    async fn handle_permission(
        &self,
        request: RequestPermissionRequest,
        responder: Responder<RequestPermissionResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        let acp_id = request.session_id.to_string();
        let options = map_options(&request.options);
        let (tx, rx) = oneshot::channel();
        self.register_permission(acp_id.clone(), options.clone(), tx);
        let core_id = self.core_session_for(&acp_id);
        let owner = {
            let lookup = self.owner_lookup.lock().unwrap_or_else(|e| e.into_inner());
            core_id.and_then(|core_id| lookup.as_ref().and_then(|lookup| lookup(&core_id)))
        };
        if let Some(owner) = owner {
            let id = InteractionId::new(format!("acp-perm-{acp_id}"))
                .unwrap_or_else(|_| InteractionId::new("acp-perm").expect("valid"));
            let view = to_interaction_view(&request, id, None, &options);
            let _ = owner.interaction_requested(view).await;
        }
        let response = rx.await.unwrap_or_else(|_| {
            RequestPermissionResponse::new(agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled)
        });
        responder.respond(response)
    }

    pub(crate) fn register_permission(
        &self,
        acp_session_id: String,
        options: Vec<PermissionOptionMap>,
        tx: oneshot::Sender<RequestPermissionResponse>,
    ) {
        self.permission_options
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(acp_session_id.clone(), options);
        self.pending_permissions.insert(acp_session_id, tx);
    }

    pub(crate) fn resolve_permission(
        &self,
        acp_session_id: &str,
        approve_always: bool,
        reject: bool,
    ) -> bool {
        let option = {
            let options = self.permission_options.lock().unwrap_or_else(|e| e.into_inner());
            options
                .get(acp_session_id)
                .and_then(|options| permission::select_option_id(options, approve_always, reject))
        };
        let Some(option_id) = option else {
            return false;
        };
        self.pending_permissions
            .resolve(acp_session_id, selected_response(option_id))
    }

    pub(crate) fn cancel_all_permissions(&self) {
        self.pending_permissions.cancel_all();
    }

    pub(crate) async fn shutdown(&self) {
        self.pending_permissions.cancel_all();
        let mut connections = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (_, connection) in connections.drain() {
            connection.driver.abort();
        }
    }

    pub(crate) async fn ensure_connection(self: &Arc<Self>, agent_id: &str) -> Result<(), String> {
        {
            let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            if connections.contains_key(agent_id) {
                return Ok(());
            }
        }
        let spec = {
            let agents = self.agents.lock().unwrap_or_else(|e| e.into_inner());
            agents
                .get(agent_id)
                .cloned()
                .ok_or_else(|| format!("ACP Agent `{agent_id}` 未安装或未配置"))?
        };
        let connection = AgentConnection::start(spec, Arc::clone(self)).await?;
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        connections.entry(agent_id.to_string()).or_insert(connection);
        Ok(())
    }

    pub(crate) fn connection(
        &self,
        agent_id: &str,
    ) -> Option<ConnectionTo<agent_client_protocol::Agent>> {
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|entry| entry.connection.clone())
    }
}

fn emit_answer_delta(owner: &SessionOwner, block_id: &str, text: &str) {
    if !text.is_empty() {
        owner.message_delta(block_id, AssistantBlockKind::Text, text);
    }
}

#[cfg(test)]
mod tests;
