
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Mutex as StdMutex, OnceLock};

use process_wrap::tokio::CommandWrap;
use qaqh_config::config::{McpServerConfig, McpTransportKind, interpolate_secret_placeholders};
use qaqh_config::secrets::SecretStore;
use rmcp::model::ProtocolVersion;
use rmcp::service::{ClientLifecycleMode, ClientServiceExt, NotificationContext};
use rmcp::transport::child_process::TokioChildProcess;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use rmcp::{ClientHandler, RoleClient};

#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;

use crate::connection::{ConnectFuture, notify_lists_changed};
use crate::error::{McpError, McpErrorKind};
use crate::sanitize::redact_secrets;

pub const STDERR_RING_BYTES: usize = 4096;

struct StderrRing {
    bytes: std::collections::VecDeque<u8>,
    secrets: Vec<String>,
}

impl Default for StderrRing {
    fn default() -> Self {
        Self {
            bytes: std::collections::VecDeque::with_capacity(STDERR_RING_BYTES),
            secrets: Vec::new(),
        }
    }
}

fn stderr_rings() -> &'static StdMutex<BTreeMap<String, StderrRing>> {
    static RINGS: OnceLock<StdMutex<BTreeMap<String, StderrRing>>> = OnceLock::new();
    RINGS.get_or_init(|| StdMutex::new(BTreeMap::new()))
}

pub(crate) fn reset_stderr_tail(server: &str, secrets: Vec<String>) {
    let mut rings = stderr_rings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    rings.insert(
        server.to_owned(),
        StderrRing {
            bytes: std::collections::VecDeque::with_capacity(STDERR_RING_BYTES),
            secrets,
        },
    );
}

pub(crate) fn push_stderr_tail(server: &str, chunk: &[u8]) {
    let mut rings = stderr_rings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let ring = rings.entry(server.to_owned()).or_default();
    for byte in chunk {
        while ring.bytes.len() >= STDERR_RING_BYTES {
            ring.bytes.pop_front();
        }
        ring.bytes.push_back(*byte);
    }
}

pub fn stderr_tail(server: &str) -> String {
    let rings = stderr_rings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(ring) = rings.get(server) else {
        return String::new();
    };
    let raw = String::from_utf8_lossy(&ring.bytes.iter().copied().collect::<Vec<u8>>()).into_owned();
    redact_secrets(&raw, &ring.secrets)
}

pub fn clear_stderr_tail(server: &str) {
    let mut rings = stderr_rings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    rings.remove(server);
}

fn resolved_secret_values(cfg: &McpServerConfig) -> Vec<String> {
    cfg.env
        .values()
        .chain(cfg.headers.values())
        .chain(cfg.args.iter())
        .filter(|value| !value.is_empty())
        .cloned()
        .collect()
}

#[doc(hidden)]
pub struct NotifyBridge {
    #[doc(hidden)]
    pub name: String,
}

impl ClientHandler for NotifyBridge {
    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        notify_lists_changed(&self.name);
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        notify_lists_changed(&self.name);
    }
}

fn spawn_pid_slot() -> &'static StdMutex<BTreeMap<String, u32>> {
    static SPAWN_PIDS: OnceLock<StdMutex<BTreeMap<String, u32>>> = OnceLock::new();
    SPAWN_PIDS.get_or_init(|| StdMutex::new(BTreeMap::new()))
}

pub(crate) fn record_spawn_pid(server: &str, pid: u32) {
    spawn_pid_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(server.to_owned(), pid);
}

pub(crate) fn take_spawn_pid(server: &str) -> Option<u32> {
    spawn_pid_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(server)
}

pub(crate) fn auto_lifecycle() -> ClientLifecycleMode {
    ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    }
}

pub(crate) fn build_stdio_command(cfg: &McpServerConfig) -> CommandWrap {

    let resolved = qaqh_config_schema::platform::resolve_command_path(&cfg.command);
    let mut command = tokio::process::Command::new(resolved);
    command.args(&cfg.args);
    command.envs(cfg.env.iter());
    if !cfg.cwd.trim().is_empty() {
        command.current_dir(cfg.cwd.trim());
    }
    let mut wrap = CommandWrap::from(command);
    #[cfg(unix)]
    wrap.wrap(ProcessGroup::leader());
    #[cfg(windows)]

    wrap.wrap(JobObject);
    wrap
}

pub(crate) fn resolve_server_secrets(
    cfg: &McpServerConfig,
    secrets: &SecretStore,
) -> Result<McpServerConfig, McpError> {
    Ok(McpServerConfig {
        env: resolve_map(&cfg.env, "env", secrets)?,
        headers: resolve_map(&cfg.headers, "headers", secrets)?,
        args: resolve_args(&cfg.args, secrets)?,
        ..cfg.clone()
    })
}

fn resolve_map(
    map: &BTreeMap<String, String>,
    label: &str,
    secrets: &SecretStore,
) -> Result<BTreeMap<String, String>, McpError> {
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let resolved = interpolate(value, secrets).map_err(|e| {
            McpError::new(McpErrorKind::ConnectFailed, format!("{label}[{key}]: {e}"))
        })?;
        out.insert(key.clone(), resolved);
    }
    Ok(out)
}

fn resolve_args(args: &[String], secrets: &SecretStore) -> Result<Vec<String>, McpError> {
    args.iter()
        .enumerate()
        .map(|(index, arg)| {
            interpolate(arg, secrets).map_err(|e| {
                McpError::new(McpErrorKind::ConnectFailed, format!("args[{index}]: {e}"))
            })
        })
        .collect()
}

fn interpolate(value: &str, secrets: &SecretStore) -> Result<String, String> {
    interpolate_secret_placeholders(value, |name| secrets.load_mcp(name))
}

pub(crate) fn connect(name: &str, cfg: &McpServerConfig, secrets: &SecretStore) -> ConnectFuture {
    let resolved = match resolve_server_secrets(cfg, secrets) {
        Ok(resolved) => resolved,
        Err(error) => return Box::pin(async move { Err(Box::new(error) as _) }),
    };
    let name = name.to_owned();
    Box::pin(async move {
        match resolved.transport {
            McpTransportKind::Stdio => {
                let command = build_stdio_command(&resolved);
                log::info!(
                    "[mcp] server {name}: spawning stdio transport (command={:?})",
                    resolved.command
                );
                let secret_values = resolved_secret_values(&resolved);
                let (transport, stderr) = TokioChildProcess::builder(command)
                    .stderr(Stdio::piped())
                    .spawn()?;
                reset_stderr_tail(&name, secret_values);
                if let Some(mut stderr) = stderr {
                    let reader_name = name.clone();
                    tokio::spawn(async move {
                        use tokio::io::AsyncReadExt;
                        let mut buf = [0u8; 1024];
                        loop {
                            match stderr.read(&mut buf).await {
                                Ok(0) => break,
                                Ok(read) => push_stderr_tail(&reader_name, &buf[..read]),
                                Err(_) => break,
                            }
                        }
                    });
                }

                if let Some(pid) = transport.id() {
                    record_spawn_pid(&name, pid);
                }
                let service = NotifyBridge { name: name.clone() }
                    .serve_with_lifecycle(transport, auto_lifecycle())
                    .await?;
                Ok(service)
            }
            McpTransportKind::Http => {

                if resolved.url.is_empty() {
                    let error = McpError::new(
                        McpErrorKind::ConnectFailed,
                        format!("server {name}: http transport requires a non-empty url"),
                    );
                    return Err(Box::new(error) as Box<dyn std::error::Error + Send + Sync>);
                }

                if let Some(_socket_path) = resolved.url.strip_prefix("unix://") {
                    #[cfg(unix)]
                    {
                        log::info!(
                            "[mcp] server {name}: connecting unix-socket transport (socket={_socket_path})"
                        );
                        let transport =
                            StreamableHttpClientTransport::from_unix_socket(_socket_path, "/mcp");
                        let service = NotifyBridge { name: name.clone() }
                            .serve_with_lifecycle(transport, auto_lifecycle())
                            .await?;
                        return Ok(service);
                    }
                    #[cfg(not(unix))]
                    {
                        let error = McpError::new(
                            McpErrorKind::ConnectFailed,
                            format!("server {name}: unix-socket transport requires unix platform"),
                        );
                        return Err(Box::new(error) as Box<dyn std::error::Error + Send + Sync>);
                    }
                }
                log::info!(
                    "[mcp] server {name}: connecting streamable HTTP transport (url={})",
                    resolved.url
                );
                let mut builder = reqwest::Client::builder();
                if !resolved.headers.is_empty() {
                    let mut headers = reqwest::header::HeaderMap::new();
                    for (key, value) in &resolved.headers {
                        let header_name = reqwest::header::HeaderName::from_bytes(key.as_bytes())
                            .map_err(
                            |e| -> Box<dyn std::error::Error + Send + Sync> {
                                format!("server {name}: invalid header name {key:?}: {e}").into()
                            },
                        )?;
                        let header_value = reqwest::header::HeaderValue::from_str(value).map_err(
                            |e| -> Box<dyn std::error::Error + Send + Sync> {
                                format!("server {name}: invalid header value for {key:?}: {e}")
                                    .into()
                            },
                        )?;
                        headers.insert(header_name, header_value);
                    }
                    builder = builder.default_headers(headers);
                }
                let client =
                    builder
                        .build()
                        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                            format!("server {name}: reqwest client build failed: {e}").into()
                        })?;
                let transport = StreamableHttpClientTransport::with_client(
                    client,
                    StreamableHttpClientTransportConfig::with_uri(resolved.url.clone()),
                );
                let service = NotifyBridge { name: name.clone() }
                    .serve_with_lifecycle(transport, auto_lifecycle())
                    .await?;
                Ok(service)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::McpErrorKind;

    fn store_with(name: &str, value: &str) -> SecretStore {
        let dir = std::env::temp_dir().join(format!(
            "qaqh-mcp-adapter-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SecretStore::new(dir.join("secrets.toml"));
        store.set_mcp(name, value).unwrap();
        store
    }

    fn server_cfg(env: BTreeMap<String, String>, args: Vec<String>) -> McpServerConfig {
        McpServerConfig {
            transport: McpTransportKind::Stdio,
            command: "node".to_owned(),
            args,
            env,
            url: String::new(),
            headers: BTreeMap::new(),
            tools: None,
            resources_enabled: true,
            default_timeout_secs: 60,
            max_concurrent_calls: 1,
            cwd: String::new(),
            enabled: true,
            origin: qaqh_config::config::McpServerOrigin::Local,
        }
    }

    #[test]
    fn resolve_replaces_placeholders_and_keeps_plain_values() {
        let secrets = store_with("ctx_key", "sk-abc123XYZ");
        let cfg = server_cfg(
            BTreeMap::from([
                ("API_KEY".to_owned(), "${secret:ctx_key}".to_owned()),
                ("MODE".to_owned(), "production".to_owned()),
                ("AUTH".to_owned(), "Bearer ${secret:ctx_key}".to_owned()),
            ]),
            vec!["--key=${secret:ctx_key}".to_owned()],
        );
        let resolved = resolve_server_secrets(&cfg, &secrets).unwrap();
        assert_eq!(resolved.env.get("API_KEY").unwrap(), "sk-abc123XYZ");
        assert_eq!(resolved.env.get("MODE").unwrap(), "production");
        assert_eq!(resolved.env.get("AUTH").unwrap(), "Bearer sk-abc123XYZ");
        assert_eq!(resolved.args[0], "--key=sk-abc123XYZ");

        assert_eq!(cfg.env.get("API_KEY").unwrap(), "${secret:ctx_key}");
    }

    #[test]
    fn resolve_missing_secret_fails_without_value_leak() {
        let secrets = store_with("ctx_key", "sk-abc123XYZ");
        let cfg = server_cfg(
            BTreeMap::from([("API_KEY".to_owned(), "${secret:nope}".to_owned())]),
            vec![],
        );
        let error = resolve_server_secrets(&cfg, &secrets).unwrap_err();
        assert_eq!(error.kind, McpErrorKind::ConnectFailed);
        assert!(error.message.contains("nope"), "报错应指明 secret 名");
        assert!(!error.message.contains("sk-abc123"), "值绝不能进错误信息");
    }

    #[test]
    fn resolve_malformed_placeholder_fails() {
        let secrets = store_with("ctx_key", "sk-abc123XYZ");
        let cfg = server_cfg(
            BTreeMap::from([("API_KEY".to_owned(), "${secret:Bad Name}".to_owned())]),
            vec![],
        );
        let error = resolve_server_secrets(&cfg, &secrets).unwrap_err();
        assert_eq!(error.kind, McpErrorKind::ConnectFailed);
    }

    #[test]
    fn build_stdio_command_applies_configured_cwd() {

        let mut cfg = server_cfg(BTreeMap::new(), vec![]);
        cfg.cwd = "/tmp/qaqh-cwd-probe".to_owned();
        let wrap = build_stdio_command(&cfg);
        assert_eq!(
            wrap.command().as_std().get_current_dir(),
            Some(std::path::Path::new("/tmp/qaqh-cwd-probe")),
            "cwd 应透进子进程工作目录"
        );

        let cfg = server_cfg(BTreeMap::new(), vec![]);
        let wrap = build_stdio_command(&cfg);
        assert_eq!(
            wrap.command().as_std().get_current_dir(),
            None,
            "空 cwd 不钉目录"
        );
    }
}
