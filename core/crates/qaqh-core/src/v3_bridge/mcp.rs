use std::collections::BTreeMap;
use std::time::Instant;

use qaqh_config::config::{McpServerConfig, McpServerOrigin, McpTransportKind};
use qaqh_config::secrets::SecretStore;
use qaqh_config::Config;
use qaqh_config_schema::ConfigStore;
use qaqh_protocol::{
    DaemonEvent, McpConnState, McpExternalCandidate, McpExternalScan, McpImportOutcome,
    McpProbeOutcome, McpRequest, McpResponse, McpRuntimeSnapshot, McpSecretEntry, McpSecretInput,
    McpServerRuntimeView, McpServerUpsert, McpToolBrief, McpTransportView, RpcError,
};

use super::{CallContext, RealBackend, bad_request, internal};

pub(super) async fn handle(
    backend: &RealBackend,
    context: &CallContext,
    request: McpRequest,
) -> Result<McpResponse, RpcError> {
    let mutating = request.is_mutating();
    let response = match request {
        McpRequest::ListStatus => Ok(McpResponse::Status(snapshot(backend).await?)),
        McpRequest::UpsertServer { server } => {
            context.identity.require_owner("Mcp::UpsertServer")?;
            upsert(backend, server).await
        }
        McpRequest::DeleteServer { name } => {
            context.identity.require_owner("Mcp::DeleteServer")?;
            delete(backend, &name).await
        }
        McpRequest::SetServerEnabled { name, enabled } => {
            context.identity.require_owner("Mcp::SetServerEnabled")?;
            set_enabled(backend, &name, enabled).await
        }
        McpRequest::ProbeServer { name } => {
            context.identity.require_owner("Mcp::ProbeServer")?;
            probe(&name).await
        }
        McpRequest::DisconnectServer { name } => {
            context.identity.require_owner("Mcp::DisconnectServer")?;
            qaqh_mcp::manager_slot().disconnect(&name).await;
            Ok(McpResponse::Disconnected { name })
        }
        McpRequest::ScanExternal => {
            context.identity.require_owner("Mcp::ScanExternal")?;
            scan().await
        }
        McpRequest::ImportExternal { names } => {
            context.identity.require_owner("Mcp::ImportExternal")?;
            import(backend, names).await
        }
    }?;
    if mutating {
        backend.publish_daemon_event(DaemonEvent::McpStatusChanged);
    }
    Ok(response)
}

fn transport_view(cfg: &McpServerConfig) -> McpTransportView {
    match cfg.transport {
        McpTransportKind::Stdio => McpTransportView::Stdio,
        McpTransportKind::Http => McpTransportView::Http,
    }
}

fn tool_briefs(conn: &qaqh_mcp::ServerConnection) -> Vec<McpToolBrief> {
    conn.cached_tools()
        .map(|tools| {
            tools
                .iter()
                .map(|tool| McpToolBrief {
                    name: tool.name.to_string(),
                    description: tool.description.as_deref().unwrap_or_default().to_owned(),
                    params: None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn view_of(manager: &qaqh_mcp::McpManager, name: &str, cfg: &McpServerConfig) -> McpServerRuntimeView {
    let conn = manager.connection(name);
    let (state, inflight, idle_secs_left, cached_tools, last_error) = match &conn {
        None => (
            if cfg.enabled {
                McpConnState::Idle
            } else {
                McpConnState::Disabled
            },
            0,
            None,
            Vec::new(),
            None,
        ),
        Some(conn) => {
            let state = match conn.status() {
                qaqh_mcp::ConnStatus::Connected { .. } => McpConnState::Ready,
                qaqh_mcp::ConnStatus::Cooling { .. } => McpConnState::Cooldown,
                qaqh_mcp::ConnStatus::ShuttingDown => McpConnState::Cooldown,
                qaqh_mcp::ConnStatus::Disconnected => {
                    if conn.last_error().is_some() {
                        McpConnState::Error
                    } else if cfg.enabled {
                        McpConnState::Idle
                    } else {
                        McpConnState::Disabled
                    }
                }
            };
            (
                state,
                conn.inflight() as u32,
                conn.idle_secs_left(),
                tool_briefs(conn),
                conn.last_error(),
            )
        }
    };
    McpServerRuntimeView {
        name: name.to_owned(),
        transport: transport_view(cfg),
        origin: cfg.origin.tag(),
        enabled: cfg.enabled,
        command: cfg.command.clone(),
        args: cfg.args.clone(),
        cwd: cfg.cwd.clone(),
        url: cfg.url.clone(),
        env_keys: cfg.env.keys().cloned().collect(),
        header_keys: cfg.headers.keys().cloned().collect(),
        tools: cfg.tools.clone(),
        default_timeout_secs: cfg.default_timeout_secs,
        max_concurrent_calls: cfg.max_concurrent_calls,
        state,
        inflight,
        idle_secs_left,
        cached_tools,
        last_error,
    }
}

pub(crate) async fn snapshot(_backend: &RealBackend) -> Result<McpRuntimeSnapshot, RpcError> {
    let manager = qaqh_mcp::manager_slot();
    let cfg = manager.config();
    let servers = cfg
        .servers
        .iter()
        .map(|(name, server)| view_of(&manager, name, server))
        .collect();
    Ok(McpRuntimeSnapshot {
        enabled: cfg.effective_enabled(),
        explicit_enabled: cfg.enabled,
        import_external: cfg.import_external,
        idle_shutdown_secs: cfg.idle_shutdown_secs,
        servers,
    })
}

fn secrets_store() -> SecretStore {
    SecretStore::default_location()
}

fn resolve_entries(
    server_name: &str,
    entries: &[McpSecretEntry],
    secrets: &SecretStore,
) -> Result<BTreeMap<String, String>, RpcError> {
    let mut out = BTreeMap::new();
    for entry in entries {
        let value = match &entry.value {
            McpSecretInput::Plain(text) => text.clone(),
            McpSecretInput::SecretPlaintext(text) => {
                let secret_name = format!("mcp-{server_name}-{}", entry.key.to_lowercase());
                secrets
                    .set_mcp(&secret_name, text)
                    .map_err(|error| bad_request(format!("写入 SecretStore 失败: {error}")))?;
                format!("${{secret:{secret_name}}}")
            }
            McpSecretInput::KeepSecretRef(text) => {
                let referenced = text
                    .strip_prefix("${secret:")
                    .and_then(|rest| rest.strip_suffix('}'))
                    .ok_or_else(|| bad_request(format!("KeepSecretRef 形状非法: {text:?}")))?;
                if !secrets.has_mcp(referenced) {
                    return Err(bad_request(format!(
                        "引用的 secret {referenced:?} 未注册；请改为提交 SecretPlaintext"
                    )));
                }
                text.clone()
            }
        };
        out.insert(entry.key.clone(), value);
    }
    Ok(out)
}

fn upsert_config(upsert: &McpServerUpsert, secrets: &SecretStore) -> Result<McpServerConfig, RpcError> {
    upsert.validate().map_err(bad_request)?;
    Ok(McpServerConfig {
        transport: match upsert.transport {
            McpTransportView::Stdio => McpTransportKind::Stdio,
            McpTransportView::Http => McpTransportKind::Http,
        },
        command: upsert.command.trim().to_owned(),
        args: upsert.args.clone(),
        env: resolve_entries(&upsert.name, &upsert.env, secrets)?,
        url: upsert.url.trim().to_owned(),
        headers: resolve_entries(&upsert.name, &upsert.headers, secrets)?,
        tools: upsert.tools.clone(),
        resources_enabled: true,
        default_timeout_secs: upsert.default_timeout_secs,
        max_concurrent_calls: upsert.max_concurrent_calls,
        cwd: upsert.cwd.trim().to_owned(),
        enabled: upsert.enabled,
        origin: McpServerOrigin::Local,
    })
}

fn save_and_publish(config: &Config) -> Result<(), RpcError> {
    let store = ConfigStore::default_location();
    config
        .save_with(&store, &secrets_store())
        .map_err(|error| internal(format!("写回 config.toml 失败: {error}")))?;
    if !qaqh_config::watch::reload_from_disk() {
        return Err(internal("config.toml 已写入但重新加载失败"));
    }
    Ok(())
}

async fn refresh_sessions(backend: &RealBackend) {
    let _ = backend.service.broadcast_reload_config().await;
}

fn apply_upsert(upsert: &McpServerUpsert) -> Result<(Config, McpServerConfig), RpcError> {
    let secrets = secrets_store();
    let server = upsert_config(upsert, &secrets)?;
    let mut config = Config::load().map_err(|error| internal(format!("读取 config.toml 失败: {error}")))?;
    if let Some(existing) = config.mcp.servers.get(&upsert.name)
        && !matches!(existing.origin, McpServerOrigin::Local)
    {
        return Err(bad_request(format!(
            "MCP 服务 {:?} 由 {} 托管，不能直接编辑；请先停用其来源插件",
            upsert.name,
            existing.origin.tag()
        )));
    }
    config
        .mcp
        .servers
        .insert(upsert.name.clone(), server.clone());
    save_and_publish(&config)?;
    Ok((config, server))
}

async fn upsert(backend: &RealBackend, upsert: McpServerUpsert) -> Result<McpResponse, RpcError> {
    let (config, server) = apply_upsert(&upsert)?;
    refresh_sessions(backend).await;
    let manager = qaqh_mcp::manager_slot();
    let _ = config;
    Ok(McpResponse::Server(view_of(
        &manager,
        &upsert.name,
        &server,
    )))
}

async fn delete(backend: &RealBackend, name: &str) -> Result<McpResponse, RpcError> {
    let mut config = Config::load().map_err(|error| internal(format!("读取 config.toml 失败: {error}")))?;
    let Some(existing) = config.mcp.servers.get(name) else {
        return Err(bad_request(format!("MCP 服务 {name:?} 不存在")));
    };
    if !matches!(existing.origin, McpServerOrigin::Local) {
        return Err(bad_request(format!(
            "MCP 服务 {name:?} 由 {} 托管，不能直接删除",
            existing.origin.tag()
        )));
    }
    config.mcp.servers.remove(name);
    save_and_publish(&config)?;
    qaqh_mcp::manager_slot().disconnect(name).await;
    refresh_sessions(backend).await;
    Ok(McpResponse::Deleted {
        name: name.to_owned(),
    })
}

async fn set_enabled(
    backend: &RealBackend,
    name: &str,
    enabled: bool,
) -> Result<McpResponse, RpcError> {
    let mut config = Config::load().map_err(|error| internal(format!("读取 config.toml 失败: {error}")))?;
    let Some(server) = config.mcp.servers.get_mut(name) else {
        return Err(bad_request(format!("MCP 服务 {name:?} 不存在")));
    };
    server.enabled = enabled;
    save_and_publish(&config)?;
    if !enabled {
        qaqh_mcp::manager_slot().disconnect(name).await;
    }
    refresh_sessions(backend).await;
    Ok(McpResponse::Enabled {
        name: name.to_owned(),
        enabled,
    })
}

async fn probe(name: &str) -> Result<McpResponse, RpcError> {
    let manager = qaqh_mcp::manager_slot();
    if manager.server_config(name).is_none() {
        return Err(bad_request(format!("MCP 服务 {name:?} 不存在")));
    }
    let started = Instant::now();
    let outcome = manager.get_or_connect(name).await;
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    match outcome {
        Ok(conn) => {
            let tool_count = conn.cached_tools().map(|tools| tools.len()).unwrap_or(0) as u32;
            Ok(McpResponse::Probe(McpProbeOutcome {
                server: name.to_owned(),
                ok: true,
                elapsed_ms,
                tool_count,
                error: None,
                stderr_tail: qaqh_mcp::adapter::stderr_tail(name),
            }))
        }
        Err(error) => Ok(McpResponse::Probe(McpProbeOutcome {
            server: name.to_owned(),
            ok: false,
            elapsed_ms,
            tool_count: 0,
            error: Some(error.message.clone()),
            stderr_tail: qaqh_mcp::adapter::stderr_tail(name),
        })),
    }
}

type ScannedServer = (
    qaqh_config::mcp_import::ExternalSource,
    qaqh_config::mcp_import::ExternalServer,
);

fn scanned_servers() -> Vec<ScannedServer> {
    let paths = qaqh_config::mcp_import::default_user_paths();
    let mut out: Vec<ScannedServer> = Vec::new();
    for server in qaqh_config::mcp_import::scan_codex(&paths.codex) {
        out.push((qaqh_config::mcp_import::ExternalSource::Codex, server));
    }
    for server in qaqh_config::mcp_import::scan_claude(
        &paths.claude,
        qaqh_config::mcp_import::ExternalSource::ClaudeUser,
    ) {
        out.push((qaqh_config::mcp_import::ExternalSource::ClaudeUser, server));
    }
    for server in qaqh_config::mcp_import::scan_opencode(&paths.opencode) {
        out.push((qaqh_config::mcp_import::ExternalSource::Opencode, server));
    }
    out
}

fn suggested_name(
    source: qaqh_config::mcp_import::ExternalSource,
    name: &str,
) -> String {
    format!("{}{}", source.merge_prefix(), name)
}

fn external_candidates(config: &Config) -> (Vec<McpExternalCandidate>, Vec<String>) {
    let paths = qaqh_config::mcp_import::default_user_paths();
    let scanned = vec![
        paths.codex.display().to_string(),
        paths.claude.display().to_string(),
        paths.opencode.display().to_string(),
    ];
    let candidates = scanned_servers()
        .into_iter()
        .map(|(source, server)| {
            let suggested = suggested_name(source, &server.name);
            let stdio = server.url.trim().is_empty();
            McpExternalCandidate {
                source: source.from_flag().to_owned(),
                name: server.name,
                already_present: config.mcp.servers.contains_key(&suggested),
                suggested_name: suggested,
                transport: if stdio {
                    McpTransportView::Stdio
                } else {
                    McpTransportView::Http
                },
                summary: if stdio {
                    format!("{} {}", server.command, server.args.join(" "))
                        .trim()
                        .to_owned()
                } else {
                    server.url
                },
            }
        })
        .collect();
    (candidates, scanned)
}

async fn scan() -> Result<McpResponse, RpcError> {
    let config =
        Config::load().map_err(|error| internal(format!("读取 config.toml 失败: {error}")))?;
    let (candidates, scanned_paths) = external_candidates(&config);
    Ok(McpResponse::External(McpExternalScan {
        candidates,
        scanned_paths,
    }))
}

async fn import(backend: &RealBackend, names: Vec<String>) -> Result<McpResponse, RpcError> {
    if names.is_empty() {
        return Err(bad_request("ImportExternal 需要至少一个服务名"));
    }
    let config =
        Config::load().map_err(|error| internal(format!("读取 config.toml 失败: {error}")))?;
    let mut selected = Vec::new();
    let mut rejected = Vec::new();
    let mut unknown = names.clone();
    for (source, server) in scanned_servers() {
        let suggested = suggested_name(source, &server.name);
        let Some(index) = unknown
            .iter()
            .position(|name| name == &server.name || name == &suggested)
        else {
            continue;
        };
        unknown.remove(index);
        let mut renamed = server;
        renamed.name = suggested;
        selected.push(renamed);
    }
    for name in unknown {
        rejected.push(format!("{name}: 外部宿主中不存在"));
    }
    if selected.is_empty() {
        return Err(bad_request(format!("没有可导入的服务: {rejected:?}")));
    }
    let mut next = config;
    let report = qaqh_config::mcp_import::import_servers(
        &selected,
        &|_| true,
        &mut next.mcp,
        &secrets_store(),
    )
    .map_err(|error| bad_request(format!("导入失败: {error}")))?;
    save_and_publish(&next)?;
    refresh_sessions(backend).await;
    Ok(McpResponse::Imported(McpImportOutcome {
        imported: report.imported,
        skipped: report.skipped_existing,
        rejected: {
            let mut all = rejected;
            all.extend(report.rejected);
            all
        },
    }))
}

#[cfg(test)]
mod upsert_tests;
