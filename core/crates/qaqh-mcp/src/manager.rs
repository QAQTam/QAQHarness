
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use qaqh_config::secrets::SecretStore;

use crate::connection::{ConnStatus, ConnectFactory, LifecycleSettings, ServerConnection};
use crate::error::{McpError, McpErrorKind};
use qaqh_config::config::{McpConfig, McpServerConfig};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub updated: Vec<String>,
    pub kept: Vec<String>,
}

pub struct McpManager {

    cfg: StdMutex<McpConfig>,
    settings: LifecycleSettings,
    gate: Arc<AtomicBool>,
    conns: StdMutex<BTreeMap<String, Arc<ServerConnection>>>,

    factory_override: Option<ConnectFactory>,

    secret_store: SecretStore,
}

impl McpManager {

    pub fn new(cfg: McpConfig) -> Arc<Self> {
        Self::build(cfg, LifecycleSettings::default(), None, None)
    }

    pub fn with_settings(cfg: McpConfig, settings: LifecycleSettings) -> Arc<Self> {
        Self::build(cfg, settings, None, None)
    }

    pub fn with_secret_store(
        cfg: McpConfig,
        settings: LifecycleSettings,
        secret_store: SecretStore,
    ) -> Arc<Self> {
        Self::build(cfg, settings, None, Some(secret_store))
    }

    pub fn with_connect_factory(
        cfg: McpConfig,
        settings: LifecycleSettings,
        factory: ConnectFactory,
    ) -> Arc<Self> {
        Self::build(cfg, settings, Some(factory), None)
    }

    fn build(
        cfg: McpConfig,
        settings: LifecycleSettings,
        factory_override: Option<ConnectFactory>,
        secret_store: Option<SecretStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cfg: StdMutex::new(cfg),
            settings,
            gate: Arc::new(AtomicBool::new(false)),
            conns: StdMutex::new(BTreeMap::new()),
            factory_override,
            secret_store: secret_store.unwrap_or_else(SecretStore::default_location),
        })
    }

    pub fn disabled() -> Arc<Self> {
        Self::new(McpConfig::default())
    }

    pub fn config(&self) -> McpConfig {
        self.lock_cfg().clone()
    }

    pub fn server_config(&self, server: &str) -> Option<McpServerConfig> {
        self.lock_cfg().servers.get(server).cloned()
    }

    pub fn enabled_servers(&self) -> Vec<String> {
        self.lock_cfg()
            .servers
            .iter()
            .filter(|(_, cfg)| cfg.enabled)
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub async fn disconnect(&self, server: &str) -> bool {
        let conn = {
            let mut conns = self.lock_conns();
            conns.remove(server)
        };
        match conn {
            Some(conn) => {
                conn.shutdown().await;
                true
            }
            None => false,
        }
    }

    fn lock_cfg(&self) -> std::sync::MutexGuard<'_, McpConfig> {
        self.cfg
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    fn snapshot_cfg(&self) -> McpConfig {
        self.lock_cfg().clone()
    }
    fn set_cfg(&self, cfg: McpConfig) {
        *self.lock_cfg() = cfg;
    }

    pub fn shutting_down(&self) -> bool {
        self.gate.load(Ordering::Relaxed)
    }

    pub fn connection(&self, server: &str) -> Option<Arc<ServerConnection>> {
        self.lock_conns().get(server).cloned()
    }

    pub fn connections(&self) -> Vec<Arc<ServerConnection>> {
        self.lock_conns().values().cloned().collect()
    }

    pub async fn apply_config(self: &Arc<Self>, new_cfg: McpConfig) -> ApplyReport {
        let mut report = ApplyReport::default();
        let old_servers = self.snapshot_cfg().servers;

        let mut removed_names = Vec::new();
        for (name, old_server_cfg) in &old_servers {
            match new_cfg.servers.get(name) {
                None => removed_names.push(name.clone()),
                Some(new_server_cfg) if new_server_cfg != old_server_cfg => {
                    report.updated.push(name.clone());
                    removed_names.push(name.clone());
                }
                Some(_) => report.kept.push(name.clone()),
            }
        }
        for name in &removed_names {
            let conn = {
                let mut conns = self.lock_conns();
                conns.remove(name)
            };
            if let Some(conn) = conn {
                conn.shutdown().await;
            }
        }
        report.removed = removed_names;

        for name in new_cfg.servers.keys() {
            if !old_servers.contains_key(name) {
                report.added.push(name.clone());
            }
        }

        if !new_cfg.effective_enabled() {
            let conns: Vec<Arc<ServerConnection>> = {
                let mut map = self.lock_conns();
                std::mem::take(&mut *map).into_values().collect()
            };
            for conn in &conns {
                conn.shutdown().await;
            }
            report.removed.append(&mut report.kept);
        }

        self.set_cfg(new_cfg);
        report
    }

    pub async fn get_or_connect(&self, server: &str) -> Result<Arc<ServerConnection>, McpError> {
        let cfg_snapshot = self.snapshot_cfg();
        if !cfg_snapshot.effective_enabled() {
            return Err(McpError::new(
                McpErrorKind::Disabled,
                "[mcp].enabled=false — enable MCP in config.toml to use MCP tools".to_owned(),
            ));
        }
        if self.gate.load(Ordering::Relaxed) {
            return Err(McpError::new(
                McpErrorKind::Shutdown,
                "daemon is shutting down; MCP calls rejected".to_owned(),
            ));
        }
        let server_cfg = cfg_snapshot.servers.get(server).cloned().ok_or_else(|| {
            let available: Vec<&str> = cfg_snapshot.servers.keys().map(String::as_str).collect();
            McpError::new(
                McpErrorKind::NotFound,
                format!("unknown MCP server {server:?}; configured: {available:?}"),
            )
        })?;
        if !server_cfg.enabled {
            return Err(McpError::new(
                McpErrorKind::Disabled,
                format!("[mcp.servers.{server}] enabled=false — 该服务已被单独停用"),
            ));
        }
        let conn = {
            let mut conns = self.lock_conns();
            if let Some(existing) = conns.get(server) {
                Arc::clone(existing)
            } else {
                let factory = self.factory_for();
                let conn = Arc::new(ServerConnection::new(
                    server.to_owned(),
                    server_cfg,
                    cfg_snapshot.idle_shutdown_secs,
                    self.settings.clone(),
                    Arc::clone(&self.gate),
                    factory,
                ));
                conns.insert(server.to_owned(), Arc::clone(&conn));
                conn
            }
        };
        conn.ensure_connected().await?;
        Ok(conn)
    }

    pub async fn prime_all(&self) {
        let cfg = self.snapshot_cfg();
        if !cfg.effective_enabled() {
            return;
        }
        for name in cfg
            .servers
            .iter()
            .filter(|(_, server)| server.enabled)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
        {
            if let Err(error) = self.get_or_connect(name.as_str()).await {
                log::warn!("[mcp] prime {name}: {error}");
            }
        }
    }

    pub fn server_status_lines(&self) -> Vec<String> {
        let shutting = self.gate.load(Ordering::Relaxed);
        self.snapshot_cfg()
            .servers
            .keys()
            .map(|name| {
                let conn = self.connection(name);
                let (state, tools, resources) = match &conn {
                    None => ("disconnected".to_owned(), 0, 0),
                    Some(conn) => {
                        let tools = conn.cached_tools().map_or(0, |tools| tools.len());
                        let resources = conn
                            .cached_resources()
                            .map_or(0, |resources| resources.len());
                        let state = match conn.status() {
                            ConnStatus::Connected { .. } => "connected".to_owned(),
                            ConnStatus::Cooling { remaining_ms } => {
                                format!("cooling ({}s left)", remaining_ms / 1000)
                            }
                            ConnStatus::Disconnected => "disconnected".to_owned(),
                            ConnStatus::ShuttingDown => "shutting_down".to_owned(),
                        };
                        (state, tools, resources)
                    }
                };
                let suffix = if shutting { " [shutting down]" } else { "" };
                format!("{name}: {state}, {tools} tool(s), {resources} resource(s){suffix}")
            })
            .collect()
    }

    pub async fn shutdown_all(&self) {
        self.gate.store(true, Ordering::Relaxed);
        let conns: Vec<Arc<ServerConnection>> = {
            let mut conns = self.lock_conns();
            std::mem::take(&mut *conns).into_values().collect()
        };
        for conn in &conns {
            conn.shutdown().await;
        }
        log::info!("[mcp] shutdown_all complete ({} connections)", conns.len());
    }

    fn factory_for(&self) -> ConnectFactory {
        match &self.factory_override {
            Some(factory) => Arc::clone(factory),
            None => {
                let secrets = self.secret_store.clone();
                Arc::new(move |name, cfg| crate::adapter::connect(name, cfg, &secrets))
            }
        }
    }

    fn lock_conns(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<ServerConnection>>> {
        self.conns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        self.gate.store(true, Ordering::Relaxed);
        let pending: Vec<Arc<ServerConnection>> = {
            let mut conns = self.lock_conns();
            std::mem::take(&mut *conns).into_values().collect()
        };
        if pending.is_empty() {
            return;
        }

        let pending_len = pending.len();
        let spawned = tokio::runtime::Handle::try_current().ok().map(|handle| {
            handle.spawn(async move {
                for conn in pending {
                    conn.shutdown().await;
                }
            });
        });
        if spawned.is_none() {
            log::warn!(
                "[mcp] manager dropped without tokio runtime; {pending_len} connection(s) left to drop-chain reaping — call shutdown_all before teardown"
            );
        }
    }
}
