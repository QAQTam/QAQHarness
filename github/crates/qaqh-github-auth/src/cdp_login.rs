//! Short-lived Chromium/Edge CDP login driver: spawns an ephemeral browser profile, polls
//! `Storage.getCookies` over loopback CDP WebSocket until GitHub `user_session` is issued,
//! converts directly to [`WebSession`], closes the browser, and wipes the temporary profile.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::credential::{WebCookie, WebSession};
use crate::error::AuthError;

pub const DEFAULT_GITHUB_LOGIN_URL: &str = "https://github.com/login";
const DEFAULT_CDP_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_CDP_POLL_INTERVAL: Duration = Duration::from_millis(1200);
const DEVTOOLS_PORT_WAIT: Duration = Duration::from_secs(15);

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

struct ChildGuard {
    child: Child,
}

impl ChildGuard {
    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn kill_and_reap(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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

    let mut cmd = Command::new(&browser);
    cmd.arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-extensions")
        .arg("--disable-sync")
        .arg(format!("--app={}", cfg.start_url))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let child = cmd
        .spawn()
        .map_err(|e| AuthError::Cdp(format!("spawn {}: {e}", browser.display())))?;
    let mut guard = ChildGuard { child };

    let ws_url = wait_for_devtools_ws_url(profile_dir.path(), &mut guard, cancel).await?;
    let result = poll_cdp_for_web_session(
        &ws_url,
        cfg.timeout,
        cfg.poll_interval,
        cancel,
        Some(&mut guard),
    )
    .await;

    // Give Browser.close a brief moment before ChildGuard drop kills any leftover process.
    tokio::time::sleep(Duration::from_millis(200)).await;
    guard.kill_and_reap();
    drop(profile_dir);
    result
}

async fn wait_for_devtools_ws_url(
    profile_dir: &Path,
    guard: &mut ChildGuard,
    cancel: &AtomicBool,
) -> Result<String, AuthError> {
    let port_file = profile_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + DEVTOOLS_PORT_WAIT;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(AuthError::Cdp("CDP login cancelled".into()));
        }
        if !guard.is_running() {
            return Err(AuthError::Cdp(
                "browser exited before DevToolsActivePort appeared".into(),
            ));
        }
        if let Ok(raw) = std::fs::read_to_string(&port_file)
            && let Some(ws_url) = parse_devtools_active_port(&raw)
        {
            return Ok(ws_url);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    Err(AuthError::Cdp(
        "timed out waiting for browser DevToolsActivePort".into(),
    ))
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

    let deadline = Instant::now() + timeout;
    let mut use_network_fallback = false;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            let _ = cdp_call(&mut ws, &mut next_id, "Browser.close", json!({})).await;
            return Err(AuthError::Cdp("CDP login cancelled".into()));
        }
        if let Some(child) = guard.as_deref_mut()
            && !child.is_running()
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
            Err(err) if !use_network_fallback => {
                if err.contains("wasn't found") || err.contains("-32601") {
                    use_network_fallback = true;
                    continue;
                }
                return Err(AuthError::Cdp(format!("CDP {method}: {err}")));
            }
            Err(err) => return Err(AuthError::Cdp(format!("CDP {method}: {err}"))),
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

async fn cdp_call<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    next_id: &mut u64,
    method: &str,
    params: Value,
) -> Result<Value, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let id = *next_id;
    *next_id = next_id.saturating_add(1);
    let payload = json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(Message::Text(payload.into()))
        .await
        .map_err(|e| format!("send: {e}"))?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = tokio::time::timeout(remaining, ws.next())
            .await
            .map_err(|_| format!("timeout waiting for CDP response to {method}"))?;
        let Some(msg) = frame else {
            return Err("CDP websocket closed".into());
        };
        let msg = msg.map_err(|e| format!("recv: {e}"))?;
        let Message::Text(text) = msg else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if val.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(err) = val.get("error") {
            return Err(err.to_string());
        }
        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(format!("timeout waiting for CDP response to {method}"))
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
}
