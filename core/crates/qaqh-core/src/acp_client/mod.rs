
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CurrentModeUpdate, InitializeRequest, RequestPermissionRequest, RequestPermissionResponse,
    SessionNotification, SessionUpdate,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Client, on_receive_notification, on_receive_request};
use qaqh_config_schema::ConfigStore;
use qaqh_protocol::{
    AcpAgentDraft, AcpAgentView, AcpProbeResultView, AcpSessionOptionsView, AssistantBlockKind,
    BlockId, InteractionId, MemberBackend, SessionId, SessionEvent, SessionSnapshot, TurnId,
    TurnTerminal, UsageInfo,
};
use qaqh_session::owner::SessionOwner;
use tokio::sync::oneshot;

mod bridge;
mod options;
mod permission;
mod registry;
mod turn;

use bridge::{Projection, notification_matches, project_update};
use options::SessionOptionsCache;
use permission::{PendingPermissions, PermissionOptionMap, selected_response};



fn tool_name_from_kind(kind: &str, title: &str) -> String {
    let kind = kind.trim();
    if kind.is_empty() || kind == "other" {
        if title.trim().is_empty() {
            "acp_tool".to_string()
        } else {
            title.trim().to_string()
        }
    } else {
        kind.to_string()
    }
}

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub(crate) struct ActiveTurn {
    pub turn_id: String,
    pub text_block: Option<Segment>,
    pub reasoning_block: Option<Segment>,
}

#[derive(Debug, Clone)]
pub(crate) struct Segment {
    pub block_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SessionEntry {
    pub options: SessionOptionsCache,
    pub supports_load_session: bool,
    pub active_turn: Option<ActiveTurn>,
    pub tool_calls: HashMap<String, String>,
}

type OwnerLookup = Arc<dyn Fn(&str) -> Option<Arc<SessionOwner>> + Send + Sync>;
type EventSink = Arc<dyn Fn(SessionEvent) + Send + Sync>;

struct AgentConnection {
    driver: tokio::task::JoinHandle<Result<(), agent_client_protocol::Error>>,
    connection: ConnectionTo<agent_client_protocol::Agent>,
}

impl AgentConnection {
    async fn start(
        spec: qaqh_config_schema::AcpAgentConfig,
        resolved: std::path::PathBuf,
        manager: Arc<AcpClientManager>,
        agent_id: String,
    ) -> Result<Self, String> {
        let config = AcpAgentConfig::new(resolved).args(spec.args.clone());
        let config = if spec.env.is_empty() {
            config
        } else {
            config.envs(spec.env.clone())
        };
        let agent = AcpAgent::new(config);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let notification_manager = Arc::clone(&manager);
        let permission_manager = Arc::clone(&manager);
        let exit_manager = Arc::clone(&manager);
        let exit_agent_id = agent_id.clone();
        let driver = tokio::spawn(async move {
            Client
                .v1()
                .on_receive_notification(
                    async move |notification: SessionNotification, _cx| {
                        notification_manager.handle_notification(notification).await;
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
                    exit_manager.drop_connection(&exit_agent_id);
                    Ok::<_, agent_client_protocol::Error>(())
                })
                .await
        });
        let connection = rx
            .await
            .map_err(|_| format!("ACP Agent `{}` 连接提前关闭", spec.id))?;
        let initialized = connection
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await
            .map_err(|error| format!("ACP Agent `{}` 握手失败：{error}", spec.id))?;
        let supports_load = initialized.agent_capabilities.load_session;
        manager.set_agent_capabilities(&agent_id, supports_load);
        Ok(Self { driver, connection })
    }
}

#[derive(Default)]
pub(crate) struct AcpClientManager {
    store: Option<ConfigStore>,
    config: Mutex<qaqh_config_schema::AcpConfig>,
    probes: Mutex<BTreeMap<String, Result<AcpProbeResultView, String>>>,
    connections: Mutex<HashMap<String, AgentConnection>>,
    pending_permissions: PendingPermissions,
    sessions: Mutex<HashMap<String, String>>,
    core_by_acp: Mutex<HashMap<String, String>>,
    session_state: Mutex<HashMap<String, SessionEntry>>,
    load_capabilities: Mutex<HashMap<String, bool>>,
    permission_options: Mutex<HashMap<String, Vec<PermissionOptionMap>>>,
    tool_calls: Mutex<HashMap<String, HashMap<String, String>>>,
    owner_lookup: Mutex<Option<OwnerLookup>>,
    event_sink: Mutex<Option<EventSink>>,
    turn_seq: AtomicU64,
}

impl AcpClientManager {
    pub(crate) fn new() -> Self {
        Self::with_store(Some(ConfigStore::default_location()))
    }

    #[cfg(test)]
    pub(crate) fn without_store() -> Self {
        Self::with_store(None)
    }

    pub(crate) fn with_store(store: Option<ConfigStore>) -> Self {
        let mut manager = Self {
            store,
            ..Default::default()
        };
        if let Err(error) = manager.reload_from_config() {
            log::error!("[acp] 初始加载 ACP 配置失败：{error}");
        }
        manager
    }

    pub(crate) fn set_owner_lookup(&self, lookup: OwnerLookup) {
        *self.owner_lookup.lock().unwrap_or_else(|e| e.into_inner()) = Some(lookup);
    }

    pub(crate) fn set_event_sink(&self, sink: EventSink) {
        *self.event_sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    fn emit_event(&self, event: SessionEvent) {
        let sink = self
            .event_sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(sink) = sink {
            sink(event);
        }
    }

    pub(crate) fn reload_from_config(&mut self) -> Result<(), String> {
        let config = match &self.store {
            Some(store) => registry::load_from_store(store)?,
            None => qaqh_config_schema::AcpConfig::default(),
        };
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        Ok(())
    }

    fn config_snapshot(&self) -> qaqh_config_schema::AcpConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn agents_view(&self) -> Vec<AcpAgentView> {
        let probes = self.probes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        registry::collect_views(&self.config_snapshot(), &probes)
    }

    pub(crate) fn list_agents(&self) -> Vec<AcpAgentView> {
        self.agents_view()
    }

    pub(crate) fn scan_agents(&self) -> Vec<AcpAgentView> {
        let config = match &self.store {
            Some(store) => match registry::load_from_store(store) {
                Ok(config) => config,
                Err(error) => {
                    log::error!("[acp] 重新扫描配置失败：{error}");
                    self.config_snapshot()
                }
            },
            None => qaqh_config_schema::AcpConfig::default(),
        };
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        let known: Vec<String> = self
            .agents_view()
            .into_iter()
            .map(|view| view.id)
            .collect();
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| known.contains(id));
        self.agents_view()
    }

    pub(crate) fn upsert_agent(&self, draft: AcpAgentDraft) -> Result<Vec<AcpAgentView>, String> {
        let Some(store) = &self.store else {
            return Err("ACP 配置存储不可用".to_string());
        };
        let env: BTreeMap<String, String> = draft.env.into_iter().collect();
        let preset = draft.id == "agy";
        let agent = qaqh_config_schema::AcpAgentConfig {
            id: draft.id.clone(),
            display_name: draft.display_name,
            command: draft.command,
            args: draft.args,
            env,
            enabled: draft.enabled,
            preset,
        };
        let config = qaqh_config_schema::acp::upsert_acp_agent(store, agent, None)?;
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        self.close_agent_connection(&draft.id);
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&draft.id);
        Ok(self.agents_view())
    }

    pub(crate) fn delete_agent(&self, agent_id: &str) -> Result<Vec<AcpAgentView>, String> {
        let Some(store) = &self.store else {
            return Err("ACP 配置存储不可用".to_string());
        };
        let config = qaqh_config_schema::acp::delete_acp_agent(store, agent_id)?;
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        self.close_agent_connection(agent_id);
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        Ok(self.agents_view())
    }

    fn close_agent_connection(&self, agent_id: &str) {
        let removed = {
            let mut connections = self
                .connections
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            connections.remove(agent_id)
        };
        if let Some(connection) = removed {
            connection.driver.abort();
        }
    }

    fn agent_config(&self, agent_id: &str) -> Result<qaqh_config_schema::AcpAgentConfig, String> {
        let config = self.config_snapshot();
        if agent_id == "agy" {
            return Ok(config
                .preset_override
                .unwrap_or_else(qaqh_config_schema::AcpAgentConfig::preset_agy));
        }
        config
            .agents
            .get(agent_id)
            .cloned()
            .ok_or_else(|| format!("ACP Agent `{agent_id}` 未配置"))
    }

    pub(crate) async fn probe_agent(self: &Arc<Self>, agent_id: &str) -> Result<AcpProbeResultView, String> {
        let config = self.config_snapshot();
        let agent = match self.agent_config(agent_id) {
            Ok(agent) => agent,
            Err(error) => {
                self.record_probe(agent_id, Err(error.clone()));
                return Err(error);
            }
        };
        if !agent.enabled {
            let error = format!("ACP Agent `{agent_id}` 已停用");
            self.record_probe(agent_id, Err(error.clone()));
            return Err(error);
        }
        let Some(resolved) = registry::resolve_command(&agent.command, &config.extra_search_paths)
        else {
            let error = format!("未找到 ACP Agent `{agent_id}` 的可执行文件 `{}`", agent.command);
            self.record_probe(agent_id, Err(error.clone()));
            return Err(error);
        };
        let probe = tokio::time::timeout(
            PROBE_TIMEOUT,
            self.run_initialize_probe(agent_id, &agent, resolved),
        )
        .await
        .map_err(|_| format!("ACP Agent `{agent_id}` 握手超时（{} 秒）", PROBE_TIMEOUT.as_secs()))
        .and_then(|result| result);
        self.record_probe(agent_id, probe.clone());
        probe
    }

    async fn run_initialize_probe(
        &self,
        agent_id: &str,
        agent: &qaqh_config_schema::AcpAgentConfig,
        resolved: std::path::PathBuf,
    ) -> Result<AcpProbeResultView, String> {
        let config = AcpAgentConfig::new(resolved).args(agent.args.clone());
        let config = if agent.env.is_empty() {
            config
        } else {
            config.envs(agent.env.clone())
        };
        let acp_agent = AcpAgent::new(config);
        let (tx, rx) = oneshot::channel();
        let driver = tokio::spawn(async move {
            let _ = Client
                .v1()
                .connect_with(acp_agent, async move |connection| {
                    let _ = tx.send(connection.clone());
                    connection.terminated().await;
                    Ok::<_, agent_client_protocol::Error>(())
                })
                .await;
        });
        let result = match rx.await {
            Ok(connection) => connection
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await
                .map(|initialized| AcpProbeResultView {
                    agent_id: agent_id.to_string(),
                    protocol_version: protocol_version_label(&initialized.protocol_version),
                    agent_name: initialized
                        .agent_info
                        .as_ref()
                        .and_then(|info| info.title.clone().or_else(|| Some(info.name.clone()))),
                    agent_version: initialized
                        .agent_info
                        .as_ref()
                        .map(|info| info.version.clone()),
                    supports_load_session: initialized.agent_capabilities.load_session,
                    auth_methods: initialized
                        .auth_methods
                        .iter()
                        .map(|method| method.id().to_string())
                        .collect(),
                })
                .map_err(|error| format!("ACP Agent `{agent_id}` 握手失败：{error}")),
            Err(_) => Err(format!("ACP Agent `{agent_id}` 启动后提前退出")),
        };
        driver.abort();
        result
    }

    fn record_probe(&self, agent_id: &str, probe: Result<AcpProbeResultView, String>) {
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(agent_id.to_string(), probe);
    }

    fn set_agent_capabilities(&self, agent_id: &str, supports_load_session: bool) {
        self.load_capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(agent_id.to_string(), supports_load_session);
    }

    pub(crate) fn agent_supports_load(&self, agent_id: &str) -> Option<bool> {
        self.load_capabilities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .copied()
    }

    pub(crate) fn bind_session(&self, session_id: &str, acp_session_id: String) {
        {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.insert(session_id.to_string(), acp_session_id.clone());
            let mut reverse = self.core_by_acp.lock().unwrap_or_else(|e| e.into_inner());
            reverse.insert(acp_session_id.clone(), session_id.to_string());
        }
        let mut state = self
            .session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.entry(session_id.to_string()).or_default();
    }

    #[cfg(test)]
    pub(crate) fn unbind_session(&self, session_id: &str) {
        let acp = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            sessions.remove(session_id)
        };
        if let Some(acp_id) = acp {
            self.core_by_acp
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&acp_id);
        }
        self.session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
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

    pub(crate) fn apply_initial_options(
        &self,
        session_id: &str,
        modes: Option<&agent_client_protocol::v1::schema::SessionModeState>,
        config_options: Option<&[agent_client_protocol::v1::schema::SessionConfigOption]>,
        supports_load_session: Option<bool>,
    ) -> Option<AcpSessionOptionsView> {
        let mut state = self
            .session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = state.entry(session_id.to_string()).or_default();
        if let Some(supports) = supports_load_session {
            entry.supports_load_session = supports;
        }
        if let Some(modes) = modes {
            entry.options.set_modes(modes);
        }
        if let Some(options) = config_options {
            entry.options.set_config_options(options);
        }
        let view = entry.options.view();
        drop(state);
        self.broadcast_options(session_id, &view);
        Some(view)
    }

    pub(crate) fn update_current_mode(&self, session_id: &str, mode_id: String) {
        let view = {
            let mut state = self
                .session_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = state.entry(session_id.to_string()).or_default();
            entry.options.set_current_mode(mode_id);
            entry.options.view()
        };
        self.broadcast_options(session_id, &view);
    }

    pub(crate) fn update_config_options(
        &self,
        session_id: &str,
        options: &[agent_client_protocol::v1::schema::SessionConfigOption],
    ) {
        let view = {
            let mut state = self
                .session_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = state.entry(session_id.to_string()).or_default();
            entry.options.set_config_options(options);
            entry.options.view()
        };
        self.broadcast_options(session_id, &view);
    }

    fn broadcast_options(&self, session_id: &str, view: &AcpSessionOptionsView) {
        let Ok(session_id) = SessionId::new(session_id.to_string()) else {
            return;
        };
        self.emit_event(SessionEvent::AcpOptionsUpdated {
            session_id,
            options: view.clone(),
        });
    }

    pub(crate) fn tool_call_started(
        &self,
        core_session_id: &str,
        acp_call_id: &str,
        title: &str,
        kind: &str,
    ) {
        let Some(owner) = self.owner_for(core_session_id) else {
            return;
        };
        let protocol_call_id = self
            .tool_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(core_session_id)
            .and_then(|calls| calls.get(acp_call_id).cloned())
            .unwrap_or_else(|| acp_call_id.to_string());
        let tool_name = tool_name_from_kind(kind, title);
        let _run = owner
            .lifecycle()
            .started(&protocol_call_id, &tool_name, None);
        self.tool_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(core_session_id.to_string())
            .or_default()
            .insert(acp_call_id.to_string(), protocol_call_id);
    }

    pub(crate) async fn tool_call_updated(
        &self,
        owner: &Arc<SessionOwner>,
        core_session_id: &str,
        acp_call_id: &str,
        title: Option<&str>,
        status: Option<&agent_client_protocol::v1::schema::ToolCallStatus>,
        output: Option<&str>,
    ) {
        let protocol_call_id = self
            .tool_calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(core_session_id)
            .and_then(|calls| calls.get(acp_call_id).cloned())
            .unwrap_or_else(|| acp_call_id.to_string());
        let tool_name = title
            .map(|title| tool_name_from_kind("other", title))
            .unwrap_or_else(|| "acp_tool".to_string());
        match status {
            Some(
                agent_client_protocol::v1::schema::ToolCallStatus::Completed
                | agent_client_protocol::v1::schema::ToolCallStatus::Failed,
            ) => {
                let settlement = turn::settlement_for(
                    &tool_name,
                    status.unwrap_or(&agent_client_protocol::v1::schema::ToolCallStatus::Completed),
                    output.map(str::to_string),
                );
                owner.lifecycle().settled(
                    &protocol_call_id,
                    &tool_name,
                    None,
                    settlement,
                );
            }
            _ => {
                let _ = owner.tool_back_to_declared(&protocol_call_id).await;
            }
        }
    }

    pub(crate) fn session_options(&self, session_id: &str) -> Option<AcpSessionOptionsView> {
        let state = self
            .session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.get(session_id).and_then(|entry| {
            let view = entry.options.view();
            (!view.is_empty()).then_some(view)
        })
    }

    fn session_supports_load(&self, session_id: &str) -> bool {
        self.session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .is_some_and(|entry| entry.supports_load_session)
    }

    pub(crate) fn supports_load_session(&self, session_id: &str) -> bool {
        self.session_supports_load(session_id)
    }

    fn owner_for(&self, core_session_id: &str) -> Option<Arc<SessionOwner>> {
        let lookup = self
            .owner_lookup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        lookup.and_then(|lookup| lookup(core_session_id))
    }

    pub(crate) async fn start_turn(
        &self,
        session_id: &str,
        input_id: &str,
        text: &str,
    ) -> Result<String, String> {
        let Some(owner) = self.owner_for(session_id) else {
            return Err(format!("ACP 会话 `{session_id}` 的 SessionOwner 不可用"));
        };
        let turn_id = format!(
            "TR-ACP-{:x}-{}",
            self.turn_seq.fetch_add(1, Ordering::Relaxed),
            db_now_ms()
        );
        owner
            .start_turn(&turn_id, Some(input_id.to_string()))
            .await
            .map_err(|error| format!("ACP 回合开始落库失败：{error}"))?;
        let block = user_block(session_id, &turn_id, text, input_id);
        if let Err(error) = owner.append_block(block).await {
            log::error!("[acp] 用户输入块落库失败 session={session_id}: {error}");
        }
        {
            let mut state = self
                .session_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = state.entry(session_id.to_string()).or_default();
            if let Some(active) = entry.active_turn.as_mut() {
                active.turn_id = turn_id.clone();
            } else {
                entry.active_turn = Some(ActiveTurn {
                    turn_id: turn_id.clone(),
                    text_block: None,
                    reasoning_block: None,
                });
            }
            entry.tool_calls.clear();
        }
        Ok(turn_id)
    }

    pub(crate) async fn finish_turn(
        &self,
        session_id: &str,
        terminal: TurnTerminal,
        usage: Option<UsageInfo>,
    ) {
        let (active, owner) = {
            let mut state = self
                .session_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state.get_mut(session_id) else {
                return;
            };
            (entry.active_turn.take(), self.owner_for(session_id))
        };
        let Some(active) = active else {
            return;
        };
        if let Some(owner) = owner {
            let turn_id = active.turn_id.clone();
            turn::flush_segments(&owner, &turn_id, &active).await;
            if let Err(error) = owner.finish_turn(&turn_id, terminal, usage).await {
                log::error!("[acp] finish_turn 落库失败 session={session_id}: {error}");
            }
        }
    }

    pub(crate) async fn handle_notification(&self, notification: SessionNotification) {
        let acp_id = notification.session_id.to_string();
        let Some(core_id) = self.core_session_for(&acp_id) else {
            return;
        };
        if !notification_matches(&notification, &acp_id) {
            return;
        }
        match &notification.update {
            SessionUpdate::CurrentModeUpdate(update) => {
                self.apply_current_mode(&core_id, update);
                return;
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                self.update_config_options(&core_id, &update.config_options);
                return;
            }
            _ => {}
        }
        let Some(owner) = self.owner_for(&core_id) else {
            return;
        };
        let projection = project_update(&notification.update);
        match projection {
            Projection::Answer(text) => {
                if !text.is_empty() {
                    self.push_segment(&core_id, AssistantBlockKind::Text, &text)
                        .await;
                    let Some(block_id) = self.current_block_id(&core_id, AssistantBlockKind::Text)
                    else {
                        return;
                    };
                    owner.message_delta(&block_id, AssistantBlockKind::Text, &text);
                }
            }
            Projection::Reasoning(text) => {
                if !text.is_empty() {
                    self.push_segment(&core_id, AssistantBlockKind::Reasoning, &text)
                        .await;
                    let Some(block_id) =
                        self.current_block_id(&core_id, AssistantBlockKind::Reasoning)
                    else {
                        return;
                    };
                    owner.message_delta(&block_id, AssistantBlockKind::Reasoning, &text);
                }
            }
            Projection::ToolStart {
                call_id,
                title,
                kind,
            } => {
                self.tool_call_started(&core_id, &call_id, &title, &kind);
            }
            Projection::ToolUpdate {
                call_id,
                title,
                status,
                output,
            } => {
                self.tool_call_updated(
                    &owner,
                    &core_id,
                    &call_id,
                    title.as_deref(),
                    status.as_ref(),
                    output.as_deref(),
                )
                .await;
            }
            Projection::Notice(text) => {
                if !text.is_empty() {
                    self.push_segment(&core_id, AssistantBlockKind::Text, &text)
                        .await;
                    let Some(block_id) = self.current_block_id(&core_id, AssistantBlockKind::Text)
                    else {
                        return;
                    };
                    owner.message_delta(&block_id, AssistantBlockKind::Text, &text);
                }
            }
            Projection::Ignore => {}
        }
    }

    fn apply_current_mode(&self, core_session_id: &str, update: &CurrentModeUpdate) {
        self.update_current_mode(core_session_id, update.current_mode_id.to_string());
    }

    async fn push_segment(
        &self,
        session_id: &str,
        kind: AssistantBlockKind,
        text: &str,
    ) {
        let mut to_flush = None;
        {
            let mut state = self
                .session_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(entry) = state.get_mut(session_id) else {
                return;
            };
            let Some(active) = entry.active_turn.as_mut() else {
                return;
            };
            let existing = match kind {
                AssistantBlockKind::Text => active.text_block.as_mut(),
                AssistantBlockKind::Reasoning => active.reasoning_block.as_mut(),
            };
            match existing {
                Some(segment) => segment.text.push_str(text),
                None => {
                    let (other, other_kind) = match kind {
                        AssistantBlockKind::Text => (
                            active.reasoning_block.take(),
                            AssistantBlockKind::Reasoning,
                        ),
                        AssistantBlockKind::Reasoning => (
                            active.text_block.take(),
                            AssistantBlockKind::Text,
                        ),
                    };
                    if let Some(previous) = other {
                        to_flush = Some((active.turn_id.clone(), previous, other_kind))
                    }
                    let segment = Segment {
                        block_id: format!(
                            "blk-acp-{}-{:x}",
                            db_now_ms(),
                            self.turn_seq.fetch_add(1, Ordering::Relaxed)
                        ),
                        text: text.to_string(),
                    };
                    match kind {
                        AssistantBlockKind::Text => active.text_block = Some(segment),
                        AssistantBlockKind::Reasoning => active.reasoning_block = Some(segment),
                    }
                }
            }
        }
        if let Some((turn_id, previous, previous_kind)) = to_flush
            && let Some(owner) = self.owner_for(session_id)
        {
            if let Err(error) = owner
                .append_assistant_block(&previous.block_id, &turn_id, previous_kind, &previous.text)
                .await
            {
                log::error!("[acp] 块落库失败 session={session_id}: {error}");
            }
        }
    }

    fn current_block_id(&self, session_id: &str, kind: AssistantBlockKind) -> Option<String> {
        let state = self
            .session_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let active = state.get(session_id)?.active_turn.as_ref()?;
        match kind {
            AssistantBlockKind::Text => active.text_block.as_ref(),
            AssistantBlockKind::Reasoning => active.reasoning_block.as_ref(),
        }
        .map(|segment| segment.block_id.clone())
    }

    async fn handle_permission(
        &self,
        request: RequestPermissionRequest,
        responder: Responder<RequestPermissionResponse>,
    ) -> Result<(), agent_client_protocol::Error> {
        let acp_id = request.session_id.to_string();
        let options = permission::map_options(&request.options);
        let (tx, rx) = oneshot::channel();
        self.register_permission(acp_id.clone(), options.clone(), tx);
        let core_id = self.core_session_for(&acp_id);
        let owner = core_id.and_then(|core_id| self.owner_for(&core_id));
        if let Some(owner) = owner {
            let id = InteractionId::new(format!("acp-perm-{acp_id}"))
                .unwrap_or_else(|_| InteractionId::new("acp-perm").expect("valid"));
            let view = permission::to_interaction_view(&request, id, None, &options);
            let _ = owner.interaction_requested(view).await;
        }
        let response = rx.await.unwrap_or_else(|_| {
            RequestPermissionResponse::new(
                agent_client_protocol::v1::schema::RequestPermissionOutcome::Cancelled,
            )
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
        let config = self.config_snapshot();
        let spec = self.agent_config(agent_id)?;
        if !spec.enabled {
            return Err(format!("ACP Agent `{agent_id}` 已停用"));
        }
        let resolved = registry::resolve_command(&spec.command, &config.extra_search_paths)
            .ok_or_else(|| format!("未找到 ACP Agent `{agent_id}` 的可执行文件 `{}`", spec.command))?;
        let connection = AgentConnection::start(
            spec,
            resolved,
            Arc::clone(self),
            agent_id.to_string(),
        )
        .await?;
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        connections
            .entry(agent_id.to_string())
            .or_insert(connection);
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

    fn drop_connection(&self, agent_id: &str) {
        let mut connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = connections.get(agent_id) {
            if entry.driver.is_finished() {
                if let Some(removed) = connections.remove(agent_id) {
                    removed.driver.abort();
                }
            }
        }
    }

    pub(crate) fn drop_dead_connection(&self, agent_id: &str) {
        let dead = {
            let connections = self.connections.lock().unwrap_or_else(|e| e.into_inner());
            connections
                .get(agent_id)
                .is_none_or(|entry| entry.driver.is_finished())
        };
        if dead {
            let removed = {
                let mut connections =
                    self.connections.lock().unwrap_or_else(|e| e.into_inner());
                connections.remove(agent_id)
            };
            if let Some(connection) = removed {
                connection.driver.abort();
            }
        }
    }

    pub(crate) fn fill_snapshot_options(&self, session: &mut SessionSnapshot) {
        if let MemberBackend::Acp { .. } = &session.backend {
            session.acp_options = self.session_options(session.session_id.as_str());
        }
    }


}
fn protocol_version_label(version: &ProtocolVersion) -> String {
    version.as_u16().to_string()
}

fn db_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn user_block(session_id: &str, turn_id: &str, text: &str, input_id: &str) -> qaqh_protocol::BlockView {
    let _ = (session_id, input_id);
    let block_id = BlockId::new(format!("blk-acp-user-{}", db_now_ms()))
        .unwrap_or_else(|_| BlockId::new("blk-acp-user").expect("valid"));
    qaqh_protocol::BlockView {
        block_id,
        turn_id: Some(TurnId::new(turn_id.to_string()).expect("turn id checked at start_turn")),
        ord: 0,
        kind: qaqh_protocol::BlockKind::User,
        content: qaqh_protocol::ContentRef::Inline {
            text: text.to_string(),
        },
        tool_call_id: None,
        created_at_ms: db_now_ms(),
        actor: Some(qaqh_protocol::BlockActor::User),
        purpose: Some(qaqh_protocol::InputPurpose::TriggerTurn),
        model: None,
        usage: None,
        generated_ms: None,
        images: Vec::new(),
        attachments: Vec::new(),
        inter_agent: None,
        subagent_terminal: None,
    }
}

#[cfg(test)]
mod tests;
