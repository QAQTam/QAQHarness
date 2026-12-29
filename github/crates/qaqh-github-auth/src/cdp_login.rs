//! Short-lived Chromium/Edge CDP login driver: spawns an ephemeral browser profile, polls
//! `Storage.getCookies` over loopback CDP WebSocket until GitHub `user_session` is issued,
//! converts directly to [`WebSession`], closes the browser, and wipes the temporary profile.

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::credential::{WebCookie, WebSession};
use crate::error::AuthError;

pub const DEFAULT_GITHUB_LOGIN_URL: &str = "https://github.com/login";
const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_CDP_POLL_INTERVAL: Duration = Duration::from_millis(1200);
const DEVTOOLS_PORT_WAIT: Duration = Duration::from_secs(15);
const MAX_STDERR_SNIPPET_BYTES: usize = 1024;
const PROFILE_CLEANUP_ATTEMPTS: usize = 10;
const PROFILE_CLEANUP_RETRY_DELAY: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub struct CdpLoginConfig {
    pub start_url: String,
    pub browser_override: Option<PathBuf>,
    pub timeout: Duration,
    pub poll_interval: Duration,
}

impl Default for CdpLoginConfig {
    fn default() -> Self {
        Self {
            start_url: DEFAULT_GITHUB_LOGIN_URL.to_owned(),
            browser_override: None,
            timeout: DEFAULT_CDP_TIMEOUT,
            poll_interval: DEFAULT_CDP_POLL_INTERVAL,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildState {
    Running,
    /// Clean exit (code 0); on Windows Chromium/Edge this can indicate bootstrap handoff.
    ExitedCleanly,
    /// Non-zero exit code or terminated by signal.
    ExitedFailed(Option<i32>),
}

struct ChildGuard {
    child: Child,
    exited: Option<ChildState>,
    stderr_log: Option<PathBuf>,
}

impl ChildGuard {
    fn new(child: Child, stderr_log: Option<PathBuf>) -> Self {
        Self {
            child,
            exited: None,
            stderr_log,
        }
    }

    fn poll_state(&mut self) -> ChildState {
        if let Some(state) = self.exited {
            return state;
        }
        let state = match self.child.try_wait() {
            Ok(None) => ChildState::Running,
            Ok(Some(status)) => {
                if status.success() {
                    ChildState::ExitedCleanly
                } else {
                    ChildState::ExitedFailed(status.code())
                }
            }
            Err(_) => ChildState::ExitedFailed(None),
        };
        if state != ChildState::Running {
            self.exited = Some(state);
        }
        state
    }

    fn stderr_snippet(&self) -> Option<String> {
        let path = self.stderr_log.as_deref()?;
        let file = File::open(path).ok()?;
        let mut buf = Vec::new();
        let _ = file.take(MAX_STDERR_SNIPPET_BYTES as u64).read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf);
        let compact = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        (!compact.is_empty()).then_some(compact)
    }

    fn kill_and_reap(&mut self) {
        if self.exited.is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.exited = Some(ChildState::ExitedFailed(None));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

/// Discovers a locally installed Edge/Chrome/Chromium executable (Windows, macOS, Linux).
pub fn discover_chromium_binary(override_path: Option<&Path>) -> Result<PathBuf, AuthError> {
    if let Some(p) = override_path {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(AuthError::Cdp(format!(
                "configured CDP browser not found: {}",
                p.display()
            )))
        };
    }
    if let Some(env_path) = std::env::var_os("QAQH_GITHUB_CDP_BROWSER") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(AuthError::Cdp(format!(
            "QAQH_GITHUB_CDP_BROWSER not found: {}",
            p.display()
        )));
    }

    for candidate in platform_browser_candidates() {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(AuthError::Cdp(
        "no Edge/Chrome/Chromium browser found (set QAQH_GITHUB_CDP_BROWSER to override)".into(),
    ))
}

#[cfg(windows)]
fn platform_browser_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let pf86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    for root in [pf86.as_deref(), pf.as_deref(), local.as_deref()]
        .into_iter()
        .flatten()
    {
        out.push(root.join(r"Microsoft\Edge\Application\msedge.exe"));
    }
    for root in [pf.as_deref(), pf86.as_deref(), local.as_deref()]
        .into_iter()
        .flatten()
    {
        out.push(root.join(r"Google\Chrome\Application\chrome.exe"));
    }
    out
}

#[cfg(target_os = "macos")]
fn platform_browser_candidates() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
    ]
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_browser_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let names = [
        "microsoft-edge",
        "microsoft-edge-stable",
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ];
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in &names {
                out.push(dir.join(name));
            }
        }
    }
    out
}

/// Launches an isolated short-lived Edge/Chrome window and captures a GitHub [`WebSession`] via CDP.
pub async fn capture_github_web_session_via_cdp(
    cfg: &CdpLoginConfig,
    cancel: &AtomicBool,
) -> Result<WebSession, AuthError> {
    if !cfg.start_url.starts_with("https://github.com/") {
        return Err(AuthError::InvalidConfig(format!(
            "CDP start_url must be https://github.com/..., got {:?}",
            cfg.start_url
        )));
    }
    let browser = discover_chromium_binary(cfg.browser_override.as_deref())?;
    let profile_dir = tempfile::Builder::new()
        .prefix("qaqh-gh-cdp-")
        .tempdir()
        .map_err(|e| AuthError::StoreIo(format!("create temp profile dir: {e}")))?;

    let stderr_path = profile_dir.path().join("cdp-stderr.log");
    let (stderr_stdio, stderr_log) = match File::create(&stderr_path) {
        Ok(file) => (Stdio::from(file), Some(stderr_path)),
        Err(_) => (Stdio::null(), None),
    };

    let mut cmd = Command::new(&browser);
    cmd.arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-extensions")
        .arg("--disable-sync")
        .arg("--disable-background-mode")
        .arg(format!("--app={}", cfg.start_url))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio);

    let child = cmd
        .spawn()
        .map_err(|e| AuthError::Cdp(format!("spawn {}: {e}", browser.display())))?;
    let mut guard = ChildGuard::new(child, stderr_log);

    let result = match wait_for_devtools_ws_url(profile_dir.path(), &mut guard, cancel).await {
        Ok(ws_url) => {
            poll_cdp_for_web_session(
                &ws_url,
                cfg.timeout,
                cfg.poll_interval,
                cancel,
                Some(&mut guard),
            )
            .await
        }
        Err(err) => Err(err),
    };

    // Give Browser.close time to exit cleanly and release Windows profile file locks.
    tokio::time::sleep(Duration::from_millis(200)).await;
    guard.kill_and_reap();
    remove_profile_dir_with_retry(profile_dir).await;
    result
}

async fn remove_profile_dir_with_retry(profile_dir: tempfile::TempDir) {
    let path = profile_dir.keep();
    for attempt in 0..PROFILE_CLEANUP_ATTEMPTS {
        match std::fs::remove_dir_all(&path) {
            Ok(()) => return,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt + 1 < PROFILE_CLEANUP_ATTEMPTS => {
                tokio::time::sleep(PROFILE_CLEANUP_RETRY_DELAY).await;
            }
            Err(_) => return,
        }
    }
}

fn format_exit_failure(code: Option<i32>, stderr: Option<&str>) -> String {
    let code_str = match code {
        Some(c) => format!("code {c}"),
        None => "signal".to_owned(),
    };
    match stderr {
        Some(msg) => format!("{code_str}; stderr: {msg}"),
        None => code_str,
    }
}

async fn wait_for_devtools_ws_url(
    profile_dir: &Path,
    guard: &mut ChildGuard,
    cancel: &AtomicBool,
) -> Result<String, AuthError> {
    let port_file = profile_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + DEVTOOLS_PORT_WAIT;
    let mut saw_clean_exit = false;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(AuthError::Cdp("CDP login cancelled".into()));
        }
        if let Ok(raw) = std::fs::read_to_string(&port_file)
            && let Some(ws_url) = parse_devtools_active_port(&raw)
        {
            return Ok(ws_url);
        }
        match guard.poll_state() {
            ChildState::Running => {}
            ChildState::ExitedCleanly => {
                // Windows Edge/Chrome bootstrap process can hand off and exit 0 before
                // the long-lived browser process writes DevToolsActivePort.
                saw_clean_exit = true;
            }
            ChildState::ExitedFailed(code) => {
                let detail = format_exit_failure(code, guard.stderr_snippet().as_deref());
                return Err(AuthError::Cdp(format!(
                    "browser exited before DevToolsActivePort appeared ({detail})"
                )));
            }
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    if let Ok(raw) = std::fs::read_to_string(&port_file)
        && let Some(ws_url) = parse_devtools_active_port(&raw)
    {
        return Ok(ws_url);
    }
    let suffix = match (saw_clean_exit, guard.stderr_snippet()) {
        (true, Some(err)) => format!(" (initial process exited with code 0; stderr: {err})"),
        (true, None) => " (initial process exited with code 0)".into(),
        (false, Some(err)) => format!(" (stderr: {err})"),
        (false, None) => String::new(),
    };
    Err(AuthError::Cdp(format!(
        "timed out waiting for browser DevToolsActivePort{suffix}"
    )))
}

pub(crate) fn parse_devtools_active_port(raw: &str) -> Option<String> {
    let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    let path = lines.next()?;
    if !path.starts_with('/') || path.contains("://") || path.contains("..") {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

#[derive(Deserialize)]
struct CdpCookieWire {
    name: String,
    value: String,
    domain: String,
    #[serde(rename = "httpOnly", default)]
    http_only: bool,
    #[serde(default)]
    expires: Option<f64>,
}

/// Connects to a loopback CDP WebSocket endpoint, polls cookies until GitHub login completes,
/// sends `Browser.close`, and returns the captured [`WebSession`].
async fn poll_cdp_for_web_session(
    ws_url: &str,
    timeout: Duration,
    poll_interval: Duration,
    cancel: &AtomicBool,
    mut guard: Option<&mut ChildGuard>,
) -> Result<WebSession, AuthError> {
    if !ws_url.starts_with("ws://127.0.0.1:") {
        return Err(AuthError::InvalidConfig(format!(
            "CDP websocket must be loopback ws://127.0.0.1:..., got {ws_url:?}"
        )));
    }

    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url)
        .await
        .map_err(|e| AuthError::Cdp(format!("CDP connect failed: {e}")))?;

    let mut next_id: u64 = 1;
    let user_agent = match cdp_call(&mut ws, &mut next_id, "Browser.getVersion", json!({})).await {
        Ok(val) => val
            .get("userAgent")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        Err(_) => None,
    };

    // If the initial bootstrap PID already handed off (exit 0), rely on CDP WebSocket liveness.
    let initial_handed_off = guard
        .as_deref_mut()
        .is_some_and(|child| child.poll_state() == ChildState::ExitedCleanly);

    let deadline = Instant::now() + timeout;
    let mut use_network_fallback = false;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            let _ = cdp_call(&mut ws, &mut next_id, "Browser.close", json!({})).await;
            return Err(AuthError::Cdp("CDP login cancelled".into()));
        }
        if !initial_handed_off
            && let Some(child) = guard.as_deref_mut()
            && child.poll_state() != ChildState::Running
        {
            return Err(AuthError::Cdp(
                "browser window was closed before GitHub login completed".into(),
            ));
        }

        let method = if use_network_fallback {
            "Network.getAllCookies"
        } else {
            "Storage.getCookies"
        };

        let result = match cdp_call(&mut ws, &mut next_id, method, json!({})).await {
            Ok(val) => val,
            Err(CdpCallError::Closed) => {
                return Err(AuthError::Cdp(
                    "browser window was closed before GitHub login completed".into(),
                ));
            }
            Err(CdpCallError::Other(err)) if !use_network_fallback => {
                if err.contains("wasn't found") || err.contains("-32601") {
                    use_network_fallback = true;
                    continue;
                }
                return Err(AuthError::Cdp(format!("CDP {method}: {err}")));
            }
            Err(CdpCallError::Other(err)) => {
                return Err(AuthError::Cdp(format!("CDP {method}: {err}")));
            }
        };

        if let Some(raw_cookies) = result.get("cookies")
            && let Ok(parsed) = serde_json::from_value::<Vec<CdpCookieWire>>(raw_cookies.clone())
        {
            let cookies: Vec<WebCookie> = parsed
                .into_iter()
                .map(|c| WebCookie {
                    name: c.name,
                    value: c.value,
                    domain: c.domain,
                    http_only: c.http_only,
                    expires_unix: c
                        .expires
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| v as i64),
                })
                .collect();

            let logged_in_ready = cookies.iter().any(|c| {
                (c.name == "logged_in" && c.value.eq_ignore_ascii_case("yes"))
                    || (c.name == "dotcom_user" && !c.value.trim().is_empty())
            });

            if logged_in_ready
                && let Ok(session) = WebSession::from_cookies(
                    cookies,
                    user_agent.clone(),
                    chrono::Utc::now().timestamp(),
                )
            {
                let _ = cdp_call(&mut ws, &mut next_id, "Browser.close", json!({})).await;
                let _ = ws.close(None).await;
                return Ok(session);
            }
        }

        tokio::time::sleep(poll_interval).await;
    }

    let _ = cdp_call(&mut ws, &mut next_id, "Browser.close", json!({})).await;
    Err(AuthError::Cdp(
        "timed out waiting for GitHub web login in browser".into(),
    ))
}

enum CdpCallError {
    Closed,
    Other(String),
}

fn map_ws_error(op: &str, err: WsError) -> CdpCallError {
    match err {
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(
            tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
        )
        | WsError::Io(_) => CdpCallError::Closed,
        other => CdpCallError::Other(format!("{op}: {other}")),
    }
}

async fn cdp_call<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    next_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<Value, CdpCallError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let id = *next_id;
    *next_id = next_id.saturating_add(1);
    let payload = json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(Message::Text(payload.into()))
        .await
        .map_err(|e| map_ws_error("send", e))?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .map_err(|_| CdpCallError::Other(format!("timeout waiting for CDP response to {method}")))?;
        let Some(msg) = frame else {
            return Err(CdpCallError::Closed);
        };
        let msg = msg.map_err(|e| map_ws_error("recv", e))?;
        let text = match msg {
            Message::Text(text) => text,
            Message::Close(_) => return Err(CdpCallError::Closed),
            _ => continue,
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if val.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(err) = val.get("error") {
            return Err(CdpCallError::Other(err.to_string()));
        }
        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(CdpCallError::Other(format!(
        "timeout waiting for CDP response to {method}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[test]
    fn parses_valid_devtools_active_port_and_rejects_traversal() {
        assert_eq!(
            parse_devtools_active_port("54321\n/devtools/browser/abc-123\n").as_deref(),
            Some("ws://127.0.0.1:54321/devtools/browser/abc-123")
        );
        assert!(parse_devtools_active_port("54321\n/../evil").is_none());
        assert!(parse_devtools_active_port("notaport\n/devtools/browser/1").is_none());
    }

    #[tokio::test]
    async fn polls_mock_cdp_until_user_session_appears_then_closes_browser() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let saw_close = Arc::new(AtomicBool::new(false));
        let saw_close_bg = Arc::clone(&saw_close);

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept ws");
            let mut cookie_polls = 0u32;
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).expect("req json");
                let id = req["id"].as_u64().expect("id");
                let method = req["method"].as_str().expect("method");
                let result = match method {
                    "Browser.getVersion" => json!({ "userAgent": "Mozilla/5.0 TestEdge/131.0" }),
                    "Storage.getCookies" => {
                        cookie_polls += 1;
                        if cookie_polls == 1 {
                            json!({ "cookies": [{ "name": "_octo", "value": "pre", "domain": ".github.com", "httpOnly": false }] })
                        } else {
                            json!({
                                "cookies": [
                                    { "name": "user_session", "value": "cdp_secret_session_42", "domain": "github.com", "httpOnly": true, "expires": 1999999999.0 },
                                    { "name": "logged_in", "value": "yes", "domain": ".github.com", "httpOnly": true },
                                    { "name": "dotcom_user", "value": "QAQTam", "domain": ".github.com", "httpOnly": false },
                                    { "name": "unrelated", "value": "drop_me", "domain": "example.com", "httpOnly": false }
                                ]
                            })
                        }
                    }
                    "Browser.close" => {
                        saw_close_bg.store(true, Ordering::SeqCst);
                        json!({})
                    }
                    _ => json!({}),
                };
                let resp = json!({ "id": id, "result": result }).to_string();
                let _ = ws.send(Message::Text(resp.into())).await;
                if method == "Browser.close" {
                    break;
                }
            }
        });

        let cancel = AtomicBool::new(false);
        let ws_url = format!("ws://{addr}/devtools/browser/mock");
        let session = poll_cdp_for_web_session(
            &ws_url,
            Duration::from_secs(5),
            Duration::from_millis(20),
            &cancel,
            None,
        )
        .await
        .expect("capture session");

        assert_eq!(session.user_agent(), "Mozilla/5.0 TestEdge/131.0");
        assert!(session.cookie_names().contains(&"user_session"));
        assert!(session.cookie_names().contains(&"dotcom_user"));
        assert!(!session.cookie_names().contains(&"unrelated"));
        assert!(saw_close.load(Ordering::SeqCst), "Browser.close must be called");
    }

    fn spawn_exiting_process(
        code: i32,
        stderr_text: Option<&str>,
        stderr_file: Option<&Path>,
    ) -> Child {
        let stderr = match stderr_file {
            Some(path) => Stdio::from(File::create(path).expect("create stderr file")),
            None => Stdio::null(),
        };
        #[cfg(windows)]
        {
            let mut cmd = Command::new("cmd");
            let script = match stderr_text {
                Some(msg) => format!("echo {msg} 1>&2 & exit /b {code}"),
                None => format!("exit /b {code}"),
            };
            cmd.args(["/C", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(stderr)
                .spawn()
                .expect("spawn cmd")
        }
        #[cfg(not(windows))]
        {
            let mut cmd = Command::new("sh");
            let script = match stderr_text {
                Some(msg) => format!("printf '%s\\n' '{msg}' >&2; exit {code}"),
                None => format!("exit {code}"),
            };
            cmd.args(["-c", &script])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(stderr)
                .spawn()
                .expect("spawn sh")
        }
    }

    #[tokio::test]
    async fn wait_for_devtools_accepts_zero_exit_handoff_when_port_appears() {
        let dir = tempfile::Builder::new()
            .prefix("qaqh-cdp-test-")
            .tempdir()
            .expect("tempdir");
        let port_file = dir.path().join("DevToolsActivePort");
        let mut guard = ChildGuard::new(spawn_exiting_process(0, None, None), None);
        tokio::time::sleep(Duration::from_millis(120)).await;

        let writer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(220)).await;
            std::fs::write(&port_file, "54321\n/devtools/browser/handoff-1\n")
                .expect("write port file");
        });

        let cancel = AtomicBool::new(false);
        let ws_url = wait_for_devtools_ws_url(dir.path(), &mut guard, &cancel)
            .await
            .expect("exit(0) handoff must keep waiting until DevToolsActivePort appears");
        writer.await.expect("writer");
        assert_eq!(ws_url, "ws://127.0.0.1:54321/devtools/browser/handoff-1");
    }

    #[tokio::test]
    async fn wait_for_devtools_fails_closed_immediately_on_nonzero_exit_with_stderr() {
        let dir = tempfile::Builder::new()
            .prefix("qaqh-cdp-crash-")
            .tempdir()
            .expect("tempdir");
        let stderr_path = dir.path().join("cdp-stderr.log");
        let mut guard = ChildGuard::new(
            spawn_exiting_process(7, Some("fatal-edge-crash"), Some(&stderr_path)),
            Some(stderr_path),
        );
        let start = Instant::now();
        let cancel = AtomicBool::new(false);
        let err = wait_for_devtools_ws_url(dir.path(), &mut guard, &cancel)
            .await
            .expect_err("non-zero browser exit must fail closed");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "must fail fast without waiting full DEVTOOLS_PORT_WAIT"
        );
        let msg = err.to_string();
        assert!(msg.contains("code 7"), "expected exit code in error: {msg}");
        assert!(
            msg.contains("fatal-edge-crash"),
            "expected stderr snippet in error: {msg}"
        );
    }

    #[tokio::test]
    async fn poll_cdp_survives_handed_off_initial_child() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept ws");
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).expect("req json");
                let id = req["id"].as_u64().expect("id");
                let method = req["method"].as_str().expect("method");
                let result = match method {
                    "Browser.getVersion" => json!({ "userAgent": "Mozilla/5.0 TestEdge/160.0" }),
                    "Storage.getCookies" => json!({
                        "cookies": [
                            { "name": "user_session", "value": "handoff_sess_99", "domain": "github.com", "httpOnly": true },
                            { "name": "logged_in", "value": "yes", "domain": ".github.com", "httpOnly": true }
                        ]
                    }),
                    _ => json!({}),
                };
                let resp = json!({ "id": id, "result": result }).to_string();
                let _ = ws.send(Message::Text(resp.into())).await;
                if method == "Browser.close" {
                    break;
                }
            }
        });

        let mut guard = ChildGuard::new(spawn_exiting_process(0, None, None), None);
        tokio::time::sleep(Duration::from_millis(120)).await;

        let cancel = AtomicBool::new(false);
        let ws_url = format!("ws://{addr}/devtools/browser/handoff");
        let session = poll_cdp_for_web_session(
            &ws_url,
            Duration::from_secs(5),
            Duration::from_millis(20),
            &cancel,
            Some(&mut guard),
        )
        .await
        .expect("handed-off exit(0) child must not abort active CDP polling");
        assert!(session.cookie_names().contains(&"user_session"));
    }

    #[tokio::test]
    async fn poll_cdp_reports_window_closed_when_ws_closes_after_handoff() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept ws");
            if let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).expect("req json");
                let id = req["id"].as_u64().expect("id");
                let resp = json!({ "id": id, "result": { "userAgent": "Mozilla/5.0" } }).to_string();
                let _ = ws.send(Message::Text(resp.into())).await;
            }
            let _ = ws.close(None).await;
        });

        let mut guard = ChildGuard::new(spawn_exiting_process(0, None, None), None);
        tokio::time::sleep(Duration::from_millis(120)).await;

        let cancel = AtomicBool::new(false);
        let ws_url = format!("ws://{addr}/devtools/browser/closed");
        let err = poll_cdp_for_web_session(
            &ws_url,
            Duration::from_secs(5),
            Duration::from_millis(20),
            &cancel,
            Some(&mut guard),
        )
        .await
        .expect_err("closing CDP websocket must abort login");
        assert!(
            err.to_string()
                .contains("browser window was closed before GitHub login completed"),
            "unexpected error: {err}"
        );
    }
}
