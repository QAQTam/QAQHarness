use std::collections::BTreeMap;
use std::sync::Once;

use futures_util::{SinkExt, StreamExt};
use qaqh_github_types::{RunConclusion, RunStatus, parse_run_conclusion, parse_run_status};
use reqwest::header::{COOKIE, HeaderMap, HeaderValue, ORIGIN, USER_AGENT};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::error::LiveError;
use crate::http::WebHttpClient;

static RUSTLS_INIT: Once = Once::new();

fn ensure_rustls_provider() {
    RUSTLS_INIT.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

#[derive(Debug, Clone, Deserialize)]
pub struct AliveFrame {
    pub e: String,
    #[serde(default)]
    pub ch: Option<String>,
    #[serde(default)]
    pub off: Option<String>,
    #[serde(default)]
    pub health: Option<bool>,
    #[serde(default)]
    pub data: Option<Value>,
}

impl AliveFrame {
    pub fn is_actions_status_message(&self) -> bool {
        if self.e != "msg" {
            return false;
        }
        let Some(ch) = self.ch.as_deref() else {
            return false;
        };
        ch.starts_with("check_runs:")
            || ch.starts_with("workflow_job:")
            || ch.starts_with("check_suites:")
            || ch.starts_with("workflow_run:")
    }

    pub fn extract_status(&self) -> Option<RunStatus> {
        self.data
            .as_ref()
            .and_then(|d| d.get("status"))
            .and_then(Value::as_str)
            .map(parse_run_status)
    }

    pub fn extract_conclusion(&self) -> Option<RunConclusion> {
        self.data
            .as_ref()
            .and_then(|d| d.get("conclusion"))
            .and_then(Value::as_str)
            .map(parse_run_conclusion)
    }

    pub fn extract_reason(&self) -> Option<String> {
        self.data
            .as_ref()
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }
}

#[derive(Debug, Clone)]
pub struct AliveOptions {
    pub max_reconnects: usize,
    pub channel_capacity: usize,
}

impl Default for AliveOptions {
    fn default() -> Self {
        Self {
            max_reconnects: 3,
            channel_capacity: 128,
        }
    }
}

/// Calls `POST /_alive` with the strict empirically measured contract (`Origin` + `GitHub-Verified-Fetch`).
pub async fn refresh_socket_url(client: &WebHttpClient) -> Result<String, LiveError> {
    let url = format!("{}/_alive", client.base_url());
    let mut headers = HeaderMap::new();
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(client.session().user_agent())
            .map_err(|e| LiveError::InvalidInput(format!("user-agent: {e}")))?,
    );
    headers.insert(
        COOKIE,
        HeaderValue::from_str(&client.session().cookie_header())
            .map_err(|e| LiveError::InvalidInput(format!("cookie: {e}")))?,
    );
    // GitHub requires Origin + GitHub-Verified-Fetch and rejects Accept: application/json with 422.
    headers.insert(ORIGIN, HeaderValue::from_static("https://github.com"));
    headers.insert("GitHub-Verified-Fetch", HeaderValue::from_static("true"));

    let resp = client
        .raw_client()
        .post(&url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| LiveError::Http(format!("POST /_alive: {e}")))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| LiveError::Http(format!("read /_alive body: {e}")))?;

    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(LiveError::SessionExpired);
    }
    if status.as_u16() == 422 {
        return Err(LiveError::ContractDrift(
            "POST /_alive returned 422 (contract or session rejected)".into(),
        ));
    }
    if !status.is_success() {
        return Err(LiveError::Http(format!("POST /_alive -> {status}")));
    }
    let wss = body.trim().to_owned();
    if !wss.starts_with("wss://") && !wss.starts_with("ws://127.0.0.1") {
        return Err(LiveError::ContractDrift(format!(
            "unexpected /_alive socket URL: {:?}",
            wss.chars().take(80).collect::<String>()
        )));
    }
    Ok(wss)
}

pub fn parse_alive_records(raw: &str) -> Vec<AliveFrame> {
    raw.split('\x1e')
        .filter(|part| !part.trim().is_empty())
        .filter_map(|part| serde_json::from_str::<AliveFrame>(part).ok())
        .collect()
}

pub struct AliveClient {
    rx: mpsc::Receiver<AliveFrame>,
    task: tokio::task::JoinHandle<()>,
}

impl AliveClient {
    pub async fn connect(
        client: WebHttpClient,
        tokens: Vec<String>,
        options: AliveOptions,
    ) -> Result<Self, LiveError> {
        ensure_rustls_provider();
        if tokens.is_empty() {
            return Err(LiveError::InvalidInput(
                "at least one signed channel token is required".into(),
            ));
        }
        let initial_url = refresh_socket_url(&client).await?;
        let (ws_stream, _) = tokio_tungstenite::connect_async(&initial_url)
            .await
            .map_err(|e| LiveError::WebSocket(format!("connect alive ws: {e}")))?;

        let (tx, rx) = mpsc::channel(options.channel_capacity.max(16));
        let task = tokio::spawn(run_alive_loop(
            client,
            tokens,
            ws_stream,
            options.max_reconnects,
            tx,
        ));

        Ok(Self { rx, task })
    }

    pub async fn next_frame(&mut self) -> Option<AliveFrame> {
        self.rx.recv().await
    }

    pub fn close(self) {
        self.task.abort();
    }
}

impl Drop for AliveClient {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_alive_loop(
    client: WebHttpClient,
    tokens: Vec<String>,
    initial_stream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    max_reconnects: usize,
    tx: mpsc::Sender<AliveFrame>,
) {
    let mut stream = initial_stream;
    let mut reconnects = 0usize;

    loop {
        let sub_map: BTreeMap<&str, &str> = tokens.iter().map(|t| (t.as_str(), "0")).collect();
        let sub_msg = json!({ "subscribe": sub_map }).to_string();
        if stream.send(Message::Text(sub_msg.into())).await.is_ok() {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(Message::Text(text)) => {
                        for frame in parse_alive_records(text.as_str()) {
                            if tx.send(frame).await.is_err() {
                                return;
                            }
                        }
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = stream.send(Message::Pong(payload)).await;
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }

        if tx.is_closed() || reconnects >= max_reconnects {
            return;
        }
        reconnects += 1;
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let Ok(next_url) = refresh_socket_url(&client).await else {
            return;
        };
        let Ok((next_stream, _)) = tokio_tungstenite::connect_async(&next_url).await else {
            return;
        };
        stream = next_stream;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::{WebCookie, WebSession};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_record_separator_delimited_alive_frames() {
        let payload = concat!(
            r#"{"e":"ack","off":"1798472716351-0","health":true}"#,
            "\x1e",
            r#"{"e":"msg","ch":"workflow_job:52327581743:package","off":"1798473420481-0","data":{"status":"completed","conclusion":"success","reason":"check_run updated"}}"#
        );
        let frames = parse_alive_records(payload);
        assert_eq!(frames.len(), 2);
        assert!(!frames[0].is_actions_status_message());
        assert!(frames[1].is_actions_status_message());
        assert_eq!(frames[1].extract_status(), Some(RunStatus::Completed));
        assert_eq!(frames[1].extract_conclusion(), Some(RunConclusion::Success));
    }

    #[tokio::test]
    async fn connects_to_mock_alive_ws_via_refresh_endpoint() {
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("ws bind");
        let ws_addr = ws_listener.local_addr().expect("ws addr");
        let ws_url = format!("ws://{ws_addr}/_sockets/u/1/ws?session=abc");

        tokio::spawn(async move {
            if let Ok((sock, _)) = ws_listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(sock).await.expect("accept ws");
                let first = ws.next().await.expect("sub msg").expect("ok");
                assert!(first.to_text().expect("text").contains("subscribe"));
                let push = r#"{"e":"msg","ch":"check_runs:161838255856","off":"1-0","data":{"status":"in_progress"}}"#;
                let _ = ws.send(Message::Text(push.into())).await;
                let _ = ws.close(None).await;
            }
        });

        let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("http bind");
        let http_addr = http_listener.local_addr().expect("http addr");
        let ws_url_reply = ws_url.clone();

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = http_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).to_ascii_lowercase();
                assert!(req.contains("origin: https://github.com"));
                assert!(req.contains("github-verified-fetch: true"));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    ws_url_reply.len(),
                    ws_url_reply
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "test_cookie".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");
        let http = WebHttpClient::with_base_url(session, format!("http://{http_addr}")).expect("cli");
        let mut alive = AliveClient::connect(
            http,
            vec!["eyJjIjoiY2hlY2tfcnVuczoxNjE4MzgyNTU4NTYiLCJ0IjoxfQ==--sig".into()],
            AliveOptions {
                max_reconnects: 0,
                channel_capacity: 16,
            },
        )
        .await
        .expect("connect");

        let frame = alive.next_frame().await.expect("frame");
        assert!(frame.is_actions_status_message());
        assert_eq!(frame.extract_status(), Some(RunStatus::InProgress));
        alive.close();
    }
}
