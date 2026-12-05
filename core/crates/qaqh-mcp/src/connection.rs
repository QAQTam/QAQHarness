
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use rmcp::service::RunningService;
use rmcp::{RoleClient, ServiceError};
use tokio::sync::Mutex as TokioMutex;
use tokio::task::JoinHandle;

use crate::error::{McpError, McpErrorKind};
use qaqh_config::config::McpServerConfig;

const MAX_CONCURRENT_CALLS_CEILING: u64 = 16;

fn effective_concurrency_cap(configured: u32) -> u64 {
    u64::from(configured).min(MAX_CONCURRENT_CALLS_CEILING)
}

fn conn_notify_slot() -> &'static StdMutex<BTreeMap<String, Weak<ServerConnection>>> {
    static CONN_NOTIFY: OnceLock<StdMutex<BTreeMap<String, Weak<ServerConnection>>>> =
        OnceLock::new();
    CONN_NOTIFY.get_or_init(|| StdMutex::new(BTreeMap::new()))
}

pub(crate) fn notify_lists_changed(server: &str) {
    let weak = conn_notify_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(server)
        .cloned();
    let Some(conn) = weak.and_then(|weak| weak.upgrade()) else {
        return;
    };
    conn.spawn_refresh_lists();
}

pub type ClientService = RunningService<RoleClient, crate::adapter::NotifyBridge>;

pub type ConnectFuture = Pin<
    Box<
        dyn Future<Output = Result<ClientService, Box<dyn std::error::Error + Send + Sync>>> + Send,
    >,
>;

pub type ConnectFactory = Arc<dyn Fn(&str, &McpServerConfig) -> ConnectFuture + Send + Sync>;

#[derive(Debug, Clone)]
pub struct LifecycleSettings {

    pub connect_timeout: Duration,

    pub reconnect_cooldown: Duration,

    pub close_timeout: Duration,

    pub idle_tick: Duration,

    pub stderr_grace: Duration,
}

impl Default for LifecycleSettings {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            reconnect_cooldown: Duration::from_secs(5),
            close_timeout: Duration::from_secs(2),
            idle_tick: Duration::from_millis(200),
            stderr_grace: Duration::from_millis(50),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnStatus {

    Connected { inflight: u64 },

    Disconnected,

    Cooling { remaining_ms: u64 },

    ShuttingDown,
}

struct ConnState {
    service: Option<Arc<TokioMutex<ClientService>>>,
    connected: bool,
    cooling_until: Option<Instant>,
    inflight: u64,

    idle_since: Option<Instant>,

    last_error: Option<String>,

    tools: Option<Arc<Vec<rmcp::model::Tool>>>,

    resources: Option<Arc<Vec<rmcp::model::Resource>>>,

    resource_templates: Option<Arc<Vec<rmcp::model::ResourceTemplate>>>,

    resources_fetch_failed: bool,

    prompts: Option<Arc<Vec<rmcp::model::Prompt>>>,
}

pub struct ServerConnection {
    name: String,
    server_cfg: McpServerConfig,

    idle_secs: AtomicU64,
    settings: LifecycleSettings,

    gate: Arc<AtomicBool>,

    pgid: StdMutex<Option<u32>>,
    state: StdMutex<ConnState>,

    connect_serializer: TokioMutex<()>,
    connect_factory: ConnectFactory,
    watchdog: StdMutex<Option<JoinHandle<()>>>,
}

impl ServerConnection {

    pub fn new(
        name: impl Into<String>,
        server_cfg: McpServerConfig,
        idle_secs: u64,
        settings: LifecycleSettings,
        gate: Arc<AtomicBool>,
        connect_factory: ConnectFactory,
    ) -> Self {
        Self {
            name: name.into(),
            server_cfg,
            idle_secs: AtomicU64::new(idle_secs),
            settings,
            gate,
            pgid: StdMutex::new(None),
            state: StdMutex::new(ConnState {
                service: None,
                connected: false,
                cooling_until: None,
                inflight: 0,
                idle_since: None,
                last_error: None,
                tools: None,
                resources: None,
                resource_templates: None,
                resources_fetch_failed: false,
                prompts: None,
            }),
            connect_serializer: TokioMutex::new(()),
            connect_factory,
            watchdog: StdMutex::new(None),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn server_config(&self) -> &McpServerConfig {
        &self.server_cfg
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ConnState> {

        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn status(&self) -> ConnStatus {
        if self.gate.load(Ordering::Relaxed) {
            return ConnStatus::ShuttingDown;
        }
        let state = self.lock_state();
        if state.connected && state.service.is_some() {
            return ConnStatus::Connected {
                inflight: state.inflight,
            };
        }
        if let Some(until) = state.cooling_until {
            let now = Instant::now();
            if now < until {
                return ConnStatus::Cooling {
                    remaining_ms: (until - now).as_millis() as u64,
                };
            }
        }
        ConnStatus::Disconnected
    }

    fn cooling_remaining(&self) -> Option<Duration> {
        let state = self.lock_state();
        state
            .cooling_until
            .and_then(|until| until.checked_duration_since(Instant::now()))
    }

    fn arm_cooldown(&self) {
        let mut state = self.lock_state();
        state.cooling_until = Some(Instant::now() + self.settings.reconnect_cooldown);
    }

    pub fn record_last_error(&self, message: String) {
        self.lock_state().last_error = Some(message);
    }

    pub fn last_error(&self) -> Option<String> {
        self.lock_state().last_error.clone()
    }

    pub fn clear_last_error(&self) {
        self.lock_state().last_error = None;
    }

    pub fn idle_secs_left(&self) -> Option<u64> {
        let idle_secs = self.idle_secs.load(Ordering::Relaxed);
        if idle_secs == 0 {
            return None;
        }
        let state = self.lock_state();
        if !state.connected {
            return None;
        }
        let idle_since = state.idle_since?;
        let elapsed = idle_since.elapsed().as_secs();
        Some(idle_secs.saturating_sub(elapsed))
    }

    pub fn inflight(&self) -> u64 {
        self.lock_state().inflight
    }

    fn failure_with_stderr(&self, kind: McpErrorKind, detail: String) -> McpError {
        let tail = crate::adapter::stderr_tail(&self.name);
        let message = if tail.trim().is_empty() {
            detail
        } else {
            format!("{detail} | stderr: {tail}")
        };
        self.record_last_error(message.clone());
        McpError::new(kind, message)
    }

    pub async fn ensure_connected(self: &Arc<Self>) -> Result<(), McpError> {
        {
            let state = self.lock_state();
            if state.connected && state.service.is_some() {
                return Ok(());
            }
        }
        let _serial = self.connect_serializer.lock().await;
        {

            let state = self.lock_state();
            if state.connected && state.service.is_some() {
                return Ok(());
            }
        }
        if self.gate.load(Ordering::Relaxed) {
            return Err(McpError::new(
                McpErrorKind::Shutdown,
                format!(
                    "server {}: daemon shutting down; lazy connect rejected",
                    self.name
                ),
            ));
        }
        if let Some(remaining) = self.cooling_remaining() {
            return Err(McpError::new(
                McpErrorKind::ConnectFailed,
                format!(
                    "server {}: reconnect cooldown {:.1}s remaining; retry later",
                    self.name,
                    remaining.as_secs_f32()
                ),
            ));
        }

        if self.gate.load(Ordering::Relaxed) {
            return Err(McpError::new(
                McpErrorKind::Shutdown,
                format!(
                    "server {}: daemon shutting down; lazy connect rejected",
                    self.name
                ),
            ));
        }

        let connect_timeout = self.settings.connect_timeout;
        let factory = Arc::clone(&self.connect_factory);
        let name = self.name.clone();
        let cfg = self.server_cfg.clone();
        let attempt = tokio::time::timeout(connect_timeout, factory(&name, &cfg)).await;
        match attempt {
            Err(_elapsed) => {
                self.arm_cooldown();
                Err(self.failure_with_stderr(
                    McpErrorKind::ConnectTimeout,
                    format!(
                        "server {}: connect timed out after {connect_timeout:?}",
                        self.name
                    ),
                ))
            }
            Ok(Err(error)) => {
                self.arm_cooldown();
                tokio::time::sleep(self.settings.stderr_grace).await;
                Err(self.failure_with_stderr(
                    McpErrorKind::ConnectFailed,
                    format!("server {}: connect failed: {error}", self.name),
                ))
            }
            Ok(Ok(service)) => {
                if self.gate.load(Ordering::Relaxed) {

                    return Err(McpError::new(
                        McpErrorKind::Shutdown,
                        format!(
                            "server {}: daemon shut down during connect; connection discarded",
                            self.name
                        ),
                    ));
                }
                self.store_connected(service);
                self.clear_last_error();

                self.refresh_tools_cache().await;

                self.refresh_resources_cache().await;

                self.refresh_prompts_cache().await;
                Ok(())
            }
        }
    }

    pub(crate) async fn refresh_tools_cache(self: &Arc<Self>) {
        let service = {
            let state = self.lock_state();
            state.service.clone()
        };
        let Some(service) = service else {
            return;
        };
        let fetched = tokio::time::timeout(Duration::from_secs(15), async {
            service.lock().await.list_all_tools().await
        })
        .await;
        match fetched {
            Ok(Ok(tools)) => {
                let count = tools.len();
                {
                    let mut state = self.lock_state();
                    state.tools = Some(Arc::new(tools));
                }
                log::info!("[mcp] server {} cached {count} tool(s)", self.name);
            }
            Ok(Err(error)) => {
                log::warn!(
                    "[mcp] server {} tools/list after connect failed: {error} — tools stay unprojected until next connect",
                    self.name
                );
            }
            Err(_elapsed) => {
                log::warn!(
                    "[mcp] server {} tools/list after connect timed out — tools stay unprojected until next connect",
                    self.name
                );
            }
        }
    }

    async fn refresh_resources_cache(self: &Arc<Self>) {
        let service = {
            let state = self.lock_state();
            state.service.clone()
        };
        let Some(service) = service else {
            return;
        };
        let fetch = async {
            let resources = service.lock().await.list_all_resources().await;
            let templates = service.lock().await.list_all_resource_templates().await;
            (resources, templates)
        };
        let fetched = tokio::time::timeout(Duration::from_secs(15), fetch).await;
        match fetched {
            Ok((Ok(resources), Ok(templates))) => {
                let (r, t) = (resources.len(), templates.len());
                {
                    let mut state = self.lock_state();
                    state.resources = Some(Arc::new(resources));
                    state.resource_templates = Some(Arc::new(templates));
                    state.resources_fetch_failed = false;
                }
                log::info!(
                    "[mcp] server {} cached {r} resource(s) + {t} template(s)",
                    self.name
                );
            }
            Ok((Err(error), _)) | Ok((_, Err(error))) => {
                self.lock_state().resources_fetch_failed = true;
                log::warn!(
                    "[mcp] server {} resources/list after connect failed: {error} — resource list stays empty until next connect",
                    self.name
                );
            }
            Err(_elapsed) => {
                self.lock_state().resources_fetch_failed = true;
                log::warn!(
                    "[mcp] server {} resources/list after connect timed out — resource list stays empty until next connect",
                    self.name
                );
            }
        }
    }

    async fn refresh_prompts_cache(self: &Arc<Self>) {
        let service = {
            let state = self.lock_state();
            state.service.clone()
        };
        let Some(service) = service else {
            return;
        };
        let fetched = tokio::time::timeout(Duration::from_secs(15), async {
            service.lock().await.list_all_prompts().await
        })
        .await;
        match fetched {
            Ok(Ok(prompts)) => {
                let count = prompts.len();
                {
                    let mut state = self.lock_state();
                    state.prompts = Some(Arc::new(prompts));
                }
                log::info!("[mcp] server {} cached {count} prompt(s)", self.name);
            }
            Ok(Err(error)) => {

                log::debug!(
                    "[mcp] server {} prompts/list unavailable ({error}) — prompts stay empty",
                    self.name
                );
            }
            Err(_elapsed) => {
                log::warn!(
                    "[mcp] server {} prompts/list after connect timed out — prompts stay empty",
                    self.name
                );
            }
        }
    }

    pub fn cached_prompts(&self) -> Option<Arc<Vec<rmcp::model::Prompt>>> {
        self.lock_state().prompts.clone()
    }

    pub async fn get_prompt(
        self: &Arc<Self>,
        name: &str,
        arguments: Option<rmcp::model::JsonObject>,
        timeout: Duration,
    ) -> Result<rmcp::model::GetPromptResult, McpError> {
        let _guard = self.begin_call()?;
        let service = {
            let state = self.lock_state();
            state.service.clone().ok_or_else(|| {
                McpError::new(
                    McpErrorKind::ConnectFailed,
                    format!("server {}: service dropped before prompts/get", self.name),
                )
            })?
        };
        let mut params = rmcp::model::GetPromptRequestParams::new(name);
        params.arguments = arguments;
        let attempt = tokio::time::timeout(timeout, async {
            service.lock().await.get_prompt(params).await
        })
        .await;
        match attempt {
            Err(_elapsed) => Err(McpError::new(
                McpErrorKind::Timeout,
                format!(
                    "server {}: prompts/get {name:?} timed out after {timeout:?} — server may still be processing",
                    self.name
                ),
            )),
            Ok(Ok(result)) => Ok(result),
            Ok(Err(ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                let detail = format!("transport closed during prompts/get {name:?}");
                self.handle_crash(&detail);
                Err(McpError::new(
                    McpErrorKind::ServerCrashed,
                    format!("server {}: {detail}", self.name),
                ))
            }
            Ok(Err(other)) => Err(McpError::new(
                McpErrorKind::Protocol,
                format!("server {}: prompts/get {name:?} failed: {other}", self.name),
            )),
        }
    }

    #[doc(hidden)]
    pub fn arm_idle_reclaim_for_tests(self: &Arc<Self>, idle: Duration) {
        {
            let mut state = self.lock_state();
            state.idle_since = Some(Instant::now() - idle);
        }
        self.idle_secs
            .store(idle.as_secs().max(1), Ordering::Relaxed);
        self.ensure_watchdog();
    }

    pub fn cached_tools(&self) -> Option<Arc<Vec<rmcp::model::Tool>>> {
        self.lock_state().tools.clone()
    }

    pub fn cached_resources(&self) -> Option<Arc<Vec<rmcp::model::Resource>>> {
        self.lock_state().resources.clone()
    }

    pub fn cached_resource_templates(&self) -> Option<Arc<Vec<rmcp::model::ResourceTemplate>>> {
        self.lock_state().resource_templates.clone()
    }

    pub fn resources_fetch_failed(&self) -> bool {
        self.lock_state().resources_fetch_failed
    }

    fn store_connected(self: &Arc<Self>, service: ClientService) {
        {
            let mut state = self.lock_state();
            state.service = Some(Arc::new(TokioMutex::new(service)));
            state.connected = true;
            state.cooling_until = None;
            state.idle_since = Some(Instant::now());
        }

        conn_notify_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(self.name.clone(), Arc::downgrade(self));

        if let Some(pid) = crate::adapter::take_spawn_pid(&self.name) {
            *self
                .pgid
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pid);
        }
        self.ensure_watchdog();
    }

    #[cfg(unix)]
    fn sweep_group(&self, reason: &str) {
        let pgid = self
            .pgid
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(pgid) = pgid else {
            return;
        };
        let reason = reason.to_owned();
        tokio::spawn(async move {

            let probe = unsafe { libc::killpg(pgid as libc::pid_t, 0) };
            if probe == 0 {

                let killed = unsafe { libc::killpg(pgid as libc::pid_t, libc::SIGKILL) };
                if killed == 0 {
                    log::info!("[mcp] group sweep ({reason}): killpg({pgid}, SIGKILL) sent");
                } else {
                    log::warn!(
                        "[mcp] group sweep ({reason}): killpg({pgid}) errno={}",
                        std::io::Error::last_os_error()
                    );
                }
            }
        });
    }

    fn ensure_watchdog(self: &Arc<Self>) {
        if self.idle_secs.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut slot = self
            .watchdog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let respawn = match slot.as_ref() {
            Some(handle) => handle.is_finished(),
            None => true,
        };
        if respawn {
            *slot = Some(self.spawn_watchdog_task());
        }
    }

    fn spawn_watchdog_task(self: &Arc<Self>) -> JoinHandle<()> {
        let weak = Arc::downgrade(self);
        let tick = self.settings.idle_tick;
        let idle = Duration::from_secs(self.idle_secs.load(Ordering::Relaxed));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                let Some(conn) = weak.upgrade() else {
                    return;
                };
                if conn.gate.load(Ordering::Relaxed) {
                    return;
                }
                let taken = {
                    let mut state = conn.lock_state();
                    if !state.connected {
                        return;
                    }
                    let due = state.inflight == 0
                        && state
                            .idle_since
                            .is_some_and(|since| since.elapsed() >= idle);
                    if due {
                        state.connected = false;
                        state.idle_since = None;
                        state.service.take()
                    } else {
                        None
                    }
                };
                if let Some(service) = taken {
                    log::info!(
                        "[mcp] server {} idle for {}s with 0 inflight — reclaiming",
                        conn.name,
                        idle.as_secs()
                    );
                    conn.close_service(service).await;
                    return;
                }
            }
        })
    }

    pub fn begin_call(self: &Arc<Self>) -> Result<CallGuard, McpError> {
        if self.gate.load(Ordering::Relaxed) {
            return Err(McpError::new(
                McpErrorKind::Shutdown,
                format!("server {}: daemon shutting down; call rejected", self.name),
            ));
        }
        {
            let mut state = self.lock_state();
            if !state.connected || state.service.is_none() {
                return Err(McpError::new(
                    McpErrorKind::ConnectFailed,
                    format!(
                        "server {}: not connected (ensure_connected must run first)",
                        self.name
                    ),
                ));
            }

            let cap = effective_concurrency_cap(self.server_cfg.max_concurrent_calls);
            if state.inflight >= cap {
                return Err(McpError::new(
                    McpErrorKind::Busy,
                    format!(
                        "server {}: {}/{} in-flight calls — max_concurrent_calls reached; retry after they drain",
                        self.name, state.inflight, cap
                    ),
                ));
            }
            state.inflight += 1;
            state.idle_since = None;
        }
        Ok(CallGuard {
            conn: Arc::clone(self),
        })
    }

    pub async fn probe_tools(self: &Arc<Self>) -> Result<Vec<String>, McpError> {
        let _guard = self.begin_call()?;
        let service = {
            let state = self.lock_state();
            state.service.clone().ok_or_else(|| {
                McpError::new(
                    McpErrorKind::ConnectFailed,
                    format!("server {}: service dropped before probe", self.name),
                )
            })?
        };
        let result = service.lock().await.list_all_tools().await;
        match result {
            Ok(tools) => Ok(tools.iter().map(|tool| tool.name.to_string()).collect()),
            Err(ServiceError::TransportClosed | ServiceError::TransportSend(_)) => {
                let detail = "transport closed (server crashed or exited)";
                self.handle_crash(detail);
                Err(McpError::new(
                    McpErrorKind::ServerCrashed,
                    format!("server {}: {detail}", self.name),
                ))
            }
            Err(other) => Err(McpError::new(
                McpErrorKind::Protocol,
                format!("server {}: tools/list failed: {other}", self.name),
            )),
        }
    }

    pub(crate) fn spawn_refresh_lists(self: &Arc<Self>) {
        if self.gate.load(Ordering::Relaxed) {
            return;
        }
        let conn = Arc::clone(self);
        tokio::spawn(async move {
            conn.refresh_tools_cache().await;
            conn.refresh_resources_cache().await;
            log::info!(
                "[mcp] server {} refreshed lists after server notification",
                conn.name
            );
        });
    }

    pub async fn call_tool(
        self: &Arc<Self>,
        tool: &str,
        args: Option<rmcp::model::JsonObject>,
        timeout: Duration,
    ) -> Result<rmcp::model::CallToolResult, McpError> {
        let _guard = self.begin_call()?;
        let service = {
            let state = self.lock_state();
            state.service.clone().ok_or_else(|| {
                McpError::new(
                    McpErrorKind::ConnectFailed,
                    format!("server {}: service dropped before call", self.name),
                )
            })?
        };
        let params = match args {
            Some(map) => {
                rmcp::model::CallToolRequestParams::new(tool.to_owned()).with_arguments(map)
            }
            None => rmcp::model::CallToolRequestParams::new(tool.to_owned()),
        };
        let attempt = tokio::time::timeout(timeout, async {
            service.lock().await.call_tool(params).await
        })
        .await;
        match attempt {
            Err(_elapsed) => Err(McpError::new(
                McpErrorKind::Timeout,
                format!(
                    "server {}: tool {tool:?} timed out after {timeout:?} — server may still be executing",
                    self.name
                ),
            )),
            Ok(Ok(result)) => Ok(result),
            Ok(Err(ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                let detail = format!("transport closed during tool {tool:?} call");
                self.handle_crash(&detail);
                Err(McpError::new(
                    McpErrorKind::ServerCrashed,
                    format!("server {}: {detail}", self.name),
                ))
            }
            Ok(Err(other)) => Err(McpError::new(
                McpErrorKind::Protocol,
                format!("server {}: tools/call {tool:?} failed: {other}", self.name),
            )),
        }
    }

    pub async fn read_resource(
        self: &Arc<Self>,
        uri: &str,
        timeout: Duration,
    ) -> Result<rmcp::model::ReadResourceResult, McpError> {
        let _guard = self.begin_call()?;
        let service = {
            let state = self.lock_state();
            state.service.clone().ok_or_else(|| {
                McpError::new(
                    McpErrorKind::ConnectFailed,
                    format!("server {}: service dropped before read", self.name),
                )
            })?
        };
        let params = rmcp::model::ReadResourceRequestParams::new(uri.to_owned());
        let attempt = tokio::time::timeout(timeout, async {
            service.lock().await.read_resource(params).await
        })
        .await;
        match attempt {
            Err(_elapsed) => Err(McpError::new(
                McpErrorKind::Timeout,
                format!(
                    "server {}: read {uri:?} timed out after {timeout:?} — server may still be processing",
                    self.name
                ),
            )),
            Ok(Ok(result)) => Ok(result),
            Ok(Err(ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                let detail = format!("transport closed during resource {uri:?} read");
                self.handle_crash(&detail);
                Err(McpError::new(
                    McpErrorKind::ServerCrashed,
                    format!("server {}: {detail}", self.name),
                ))
            }
            Ok(Err(other)) => Err(McpError::new(
                McpErrorKind::ToolError,
                format!(
                    "server {}: resources/read {uri:?} failed: {other}",
                    self.name
                ),
            )),
        }
    }

    pub fn try_send_cancelled(self: &Arc<Self>, reason: &str) {
        let service = {
            let state = self.lock_state();
            state.service.clone()
        };
        let Some(service) = service else {
            return;
        };
        let reason = reason.to_owned();
        tokio::spawn(async move {
            let notification = rmcp::model::ClientNotification::CancelledNotification(
                rmcp::model::Notification::new(rmcp::model::CancelledNotificationParam::new(
                    None,
                    Some(reason),
                )),
            );
            if let Err(error) = service.lock().await.send_notification(notification).await {
                log::debug!("[mcp] cancelled notification send failed (best-effort): {error}");
            }
        });
    }

    pub fn handle_crash(&self, detail: &str) {

        conn_notify_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.name);
        let (service, _had_tools) = {
            let mut state = self.lock_state();
            state.connected = false;
            state.idle_since = None;
            let had_tools = state.tools.take().is_some();

            state.resources = None;
            state.resource_templates = None;
            (state.service.take(), had_tools)
        };
        drop(service);
        self.record_last_error(format!(
            "server {} crashed: {detail} | stderr: {}",
            self.name,
            crate::adapter::stderr_tail(&self.name)
        ));
        log::warn!("[mcp] server {} crashed: {detail}", self.name);

        #[cfg(unix)]
        self.sweep_group("crash");
    }

    pub async fn shutdown(&self) {

        conn_notify_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.name);
        self.abort_watchdog();
        let service = {
            let mut state = self.lock_state();
            state.connected = false;
            state.idle_since = None;
            state.service.take()
        };
        if let Some(service) = service {
            self.close_service(service).await;
        }
    }

    async fn close_service(&self, service: Arc<TokioMutex<ClientService>>) {
        let close_timeout = self.settings.close_timeout;
        let mut guard = service.lock().await;
        if let Err(error) = guard.close_with_timeout(close_timeout).await {
            log::warn!("[mcp] server {} close errored: {error}", self.name);
        }
        drop(guard);

        #[cfg(unix)]
        self.sweep_group("close");
    }

    fn abort_watchdog(&self) {
        if let Some(handle) = self
            .watchdog
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

impl Drop for ServerConnection {
    fn drop(&mut self) {

        self.abort_watchdog();

    }
}

pub struct CallGuard {
    conn: Arc<ServerConnection>,
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        let mut state = self
            .conn
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.inflight = state.inflight.saturating_sub(1);
        if state.inflight == 0 {
            state.idle_since = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_CONCURRENT_CALLS_CEILING, effective_concurrency_cap};

    #[test]
    fn mcp_runtime_concurrency_clamped_to_16() {
        assert_eq!(MAX_CONCURRENT_CALLS_CEILING, 16);
        assert_eq!(effective_concurrency_cap(0), 0);
        assert_eq!(effective_concurrency_cap(1), 1);
        assert_eq!(effective_concurrency_cap(16), 16);

        assert_eq!(effective_concurrency_cap(17), 16);
        assert_eq!(effective_concurrency_cap(64), 16);
        assert_eq!(effective_concurrency_cap(u32::MAX), 16);
    }
}
