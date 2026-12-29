use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::Deserialize;

use crate::credential::OAuthToken;
use crate::error::AuthError;

/// Public OAuth App Client ID registered for QAQHarness (Device Flow; no client_secret embedded).
pub const QAQH_GITHUB_OAUTH_CLIENT_ID: &str = "Ov23li8pzQ8aIB9n3S5O";

const DEFAULT_GITHUB_HOST: &str = "https://github.com";
const DEFAULT_POLL_INTERVAL_SECS: u64 = 5;
const SLOW_DOWN_INCREMENT_SECS: u64 = 5;
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthAppConfig {
    pub client_id: String,
    pub scopes: Vec<String>,
    pub host_base_url: String,
}

impl OAuthAppConfig {
    pub fn qaqh_default() -> Self {
        Self::github_com(
            QAQH_GITHUB_OAUTH_CLIENT_ID,
            vec!["repo".into(), "workflow".into(), "read:org".into()],
        )
    }

    pub fn github_com(client_id: impl Into<String>, scopes: Vec<String>) -> Self {
        Self {
            client_id: client_id.into(),
            scopes,
            host_base_url: DEFAULT_GITHUB_HOST.to_owned(),
        }
    }

    pub fn validate(&self) -> Result<(), AuthError> {
        if self.client_id.trim().is_empty() {
            return Err(AuthError::InvalidConfig(
                "client_id must not be empty".into(),
            ));
        }
        let base = self.host_base_url.trim();
        if !base.starts_with("https://") && !base.starts_with("http://127.0.0.1") {
            return Err(AuthError::InvalidConfig(format!(
                "host_base_url must be https:// or local loopback, got {base:?}"
            )));
        }
        Ok(())
    }

    fn scope_param(&self) -> String {
        self.scopes
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{}", self.host_base_url.trim_end_matches('/'), path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in_secs: u64,
    pub interval_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePollOutcome {
    Authorized(OAuthToken),
    Pending,
    SlowDown { new_interval_secs: Option<u64> },
    Expired,
    AccessDenied,
}

#[derive(Clone)]
pub struct DeviceFlowClient {
    http: reqwest::Client,
}

impl DeviceFlowClient {
    pub fn new() -> Result<Self, AuthError> {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .user_agent("QAQHarness-GitHub/27.12")
            .build()
            .map_err(|e| AuthError::Http(format!("build client: {e}")))?;
        Ok(Self { http })
    }

    pub async fn start_device_flow(
        &self,
        cfg: &OAuthAppConfig,
    ) -> Result<DeviceCodeResponse, AuthError> {
        cfg.validate()?;
        let url = cfg.endpoint("/login/device/code");
        let scope = cfg.scope_param();
        let params = [
            ("client_id", cfg.client_id.as_str()),
            ("scope", scope.as_str()),
        ];

        let resp = self
            .http
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&params)
            .send()
            .await
            .map_err(|e| AuthError::Http(format!("POST /login/device/code: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| AuthError::Http(format!("read device code body: {e}")))?;

        if !status.is_success() {
            return Err(AuthError::Http(format!(
                "POST /login/device/code -> {status}"
            )));
        }

        #[derive(Deserialize)]
        struct Wire {
            device_code: Option<String>,
            user_code: Option<String>,
            verification_uri: Option<String>,
            expires_in: Option<u64>,
            interval: Option<u64>,
            error: Option<String>,
            error_description: Option<String>,
        }

        let wire: Wire = serde_json::from_str(&body)
            .map_err(|e| AuthError::InvalidPayload(format!("device code json: {e}")))?;
        if let Some(code) = wire.error {
            return Err(AuthError::OAuthProtocol {
                code,
                description: wire.error_description.unwrap_or_default(),
            });
        }
        let device_code = wire
            .device_code
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AuthError::InvalidPayload("missing device_code".into()))?;
        let user_code = wire
            .user_code
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AuthError::InvalidPayload("missing user_code".into()))?;
        let verification_uri = wire
            .verification_uri
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AuthError::InvalidPayload("missing verification_uri".into()))?;

        Ok(DeviceCodeResponse {
            device_code,
            user_code,
            verification_uri,
            expires_in_secs: wire.expires_in.unwrap_or(900),
            interval_secs: wire.interval.unwrap_or(DEFAULT_POLL_INTERVAL_SECS).max(1),
        })
    }

    pub async fn poll_once(
        &self,
        cfg: &OAuthAppConfig,
        device_code: &str,
    ) -> Result<DevicePollOutcome, AuthError> {
        cfg.validate()?;
        if device_code.trim().is_empty() {
            return Err(AuthError::InvalidConfig(
                "device_code must not be empty".into(),
            ));
        }
        let url = cfg.endpoint("/login/oauth/access_token");
        let params = [
            ("client_id", cfg.client_id.as_str()),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];

        let resp = self
            .http
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&params)
            .send()
            .await
            .map_err(|e| AuthError::Http(format!("POST /login/oauth/access_token: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| AuthError::Http(format!("read access_token body: {e}")))?;
        if !status.is_success() {
            return Err(AuthError::Http(format!(
                "POST /login/oauth/access_token -> {status}"
            )));
        }

        #[derive(Deserialize)]
        struct Wire {
            access_token: Option<String>,
            token_type: Option<String>,
            scope: Option<String>,
            expires_in: Option<i64>,
            refresh_token: Option<String>,
            refresh_token_expires_in: Option<i64>,
            error: Option<String>,
            error_description: Option<String>,
            interval: Option<u64>,
        }

        let wire: Wire = serde_json::from_str(&body)
            .map_err(|e| AuthError::InvalidPayload(format!("access_token json: {e}")))?;

        if let Some(error) = wire.error {
            return match error.as_str() {
                "authorization_pending" => Ok(DevicePollOutcome::Pending),
                "slow_down" => Ok(DevicePollOutcome::SlowDown {
                    new_interval_secs: wire.interval,
                }),
                "expired_token" => Ok(DevicePollOutcome::Expired),
                "access_denied" => Ok(DevicePollOutcome::AccessDenied),
                other => Err(AuthError::OAuthProtocol {
                    code: other.to_owned(),
                    description: wire.error_description.unwrap_or_default(),
                }),
            };
        }

        let now = Utc::now().timestamp();
        let token = build_token_from_wire(
            wire.access_token,
            wire.token_type,
            wire.scope,
            wire.expires_in,
            wire.refresh_token,
            wire.refresh_token_expires_in,
            now,
        )?;
        Ok(DevicePollOutcome::Authorized(token))
    }

    /// Exchanges a Device-Flow `refresh_token` for a rotated token pair without `client_secret`.
    pub async fn refresh_access_token(
        &self,
        cfg: &OAuthAppConfig,
        refresh_token: &str,
    ) -> Result<OAuthToken, AuthError> {
        cfg.validate()?;
        if refresh_token.trim().is_empty() {
            return Err(AuthError::InvalidConfig(
                "refresh_token must not be empty".into(),
            ));
        }
        let url = cfg.endpoint("/login/oauth/access_token");
        let params = [
            ("client_id", cfg.client_id.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ];
        let resp = self
            .http
            .post(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&params)
            .send()
            .await
            .map_err(|e| AuthError::Http(format!("POST /login/oauth/access_token refresh: {e}")))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| AuthError::Http(format!("read refresh body: {e}")))?;
        if !status.is_success() {
            return Err(AuthError::Http(format!(
                "POST /login/oauth/access_token refresh -> {status}"
            )));
        }

        #[derive(Deserialize)]
        struct RefreshWire {
            access_token: Option<String>,
            token_type: Option<String>,
            scope: Option<String>,
            expires_in: Option<i64>,
            refresh_token: Option<String>,
            refresh_token_expires_in: Option<i64>,
            error: Option<String>,
            error_description: Option<String>,
        }
        let wire: RefreshWire = serde_json::from_str(&body)
            .map_err(|e| AuthError::InvalidPayload(format!("refresh json: {e}")))?;
        if let Some(code) = wire.error {
            return Err(AuthError::OAuthProtocol {
                code,
                description: wire.error_description.unwrap_or_default(),
            });
        }
        let now = Utc::now().timestamp();
        build_token_from_wire(
            wire.access_token,
            wire.token_type,
            wire.scope,
            wire.expires_in,
            wire.refresh_token,
            wire.refresh_token_expires_in,
            now,
        )
    }

    pub async fn poll_until_authorized(
        &self,
        cfg: &OAuthAppConfig,
        device: &DeviceCodeResponse,
        cancel: &AtomicBool,
    ) -> Result<OAuthToken, AuthError> {
        let deadline = Instant::now() + Duration::from_secs(device.expires_in_secs);
        let mut interval_secs = device.interval_secs.max(1);

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(AuthError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(AuthError::Expired);
            }
            let sleep_dur = Duration::from_secs(interval_secs).min(deadline - Instant::now());
            tokio::time::sleep(sleep_dur).await;
            if cancel.load(Ordering::Relaxed) {
                return Err(AuthError::Cancelled);
            }

            match self.poll_once(cfg, &device.device_code).await? {
                DevicePollOutcome::Authorized(token) => return Ok(token),
                DevicePollOutcome::Pending => {}
                DevicePollOutcome::SlowDown { new_interval_secs } => {
                    interval_secs = new_interval_secs
                        .unwrap_or(interval_secs.saturating_add(SLOW_DOWN_INCREMENT_SECS))
                        .max(1);
                }
                DevicePollOutcome::Expired => return Err(AuthError::Expired),
                DevicePollOutcome::AccessDenied => return Err(AuthError::AccessDenied),
            }
        }
    }
}

fn build_token_from_wire(
    access_token: Option<String>,
    token_type: Option<String>,
    scope: Option<String>,
    expires_in: Option<i64>,
    refresh_token: Option<String>,
    refresh_token_expires_in: Option<i64>,
    now_unix: i64,
) -> Result<OAuthToken, AuthError> {
    let access_token =
        access_token.ok_or_else(|| AuthError::InvalidPayload("missing access_token".into()))?;
    let scopes = scope
        .unwrap_or_default()
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let expires_at = expires_in
        .filter(|secs| *secs > 0)
        .map(|secs| now_unix.saturating_add(secs));
    let refresh_expires_at = refresh_token_expires_in
        .filter(|secs| *secs > 0)
        .map(|secs| now_unix.saturating_add(secs));
    Ok(OAuthToken::new(
        access_token,
        token_type.unwrap_or_else(|| "bearer".to_owned()),
        scopes,
        now_unix,
        None,
    )?
    .with_expiry(expires_at, refresh_token, refresh_expires_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_oauth_server(responses: Vec<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let counter = Arc::new(AtomicUsize::new(0));
        let responses = Arc::new(responses);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let idx = counter.fetch_add(1, Ordering::SeqCst);
                let body = responses.get(idx).copied().unwrap_or(r#"{"error":"expired_token"}"#);
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        format!("http://{addr}")
    }

    #[tokio::test]
    async fn device_flow_handles_pending_slow_down_and_authorization() {
        let base = spawn_mock_oauth_server(vec![
            r#"{"device_code":"dev_1","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","expires_in":60,"interval":1}"#,
            r#"{"error":"authorization_pending"}"#,
            r#"{"error":"slow_down","interval":2}"#,
            r#"{"access_token":"gho_mock_token_ok","token_type":"bearer","scope":"repo,workflow"}"#,
        ])
        .await;

        let cfg = OAuthAppConfig {
            client_id: "Ov23liTestClient".into(),
            scopes: vec!["repo".into(), "workflow".into()],
            host_base_url: base,
        };
        let client = DeviceFlowClient::new().expect("client");

        let device = client.start_device_flow(&cfg).await.expect("start");
        assert_eq!(device.user_code, "ABCD-1234");
        assert_eq!(device.device_code, "dev_1");

        assert_eq!(
            client.poll_once(&cfg, &device.device_code).await.expect("poll 1"),
            DevicePollOutcome::Pending
        );
        assert_eq!(
            client.poll_once(&cfg, &device.device_code).await.expect("poll 2"),
            DevicePollOutcome::SlowDown {
                new_interval_secs: Some(2)
            }
        );
        let outcome = client.poll_once(&cfg, &device.device_code).await.expect("poll 3");
        match outcome {
            DevicePollOutcome::Authorized(token) => {
                assert_eq!(token.access_token(), "gho_mock_token_ok");
                assert_eq!(token.scopes(), &["repo", "workflow"]);
            }
            other => panic!("expected Authorized, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn refreshes_expiring_device_flow_token_with_rotation() {
        let base = spawn_mock_oauth_server(vec![
            r#"{"access_token":"ghu_rotated_1","token_type":"bearer","scope":"repo","expires_in":28800,"refresh_token":"ghr_new_1","refresh_token_expires_in":15897600}"#,
        ])
        .await;
        let cfg = OAuthAppConfig {
            client_id: QAQH_GITHUB_OAUTH_CLIENT_ID.into(),
            scopes: vec!["repo".into()],
            host_base_url: base,
        };
        let client = DeviceFlowClient::new().expect("client");
        let rotated = client
            .refresh_access_token(&cfg, "ghr_old_0")
            .await
            .expect("refresh");
        assert_eq!(rotated.access_token(), "ghu_rotated_1");
        assert_eq!(rotated.refresh_token(), Some("ghr_new_1"));
        assert!(rotated.expires_at_unix().is_some());
        let dbg = format!("{rotated:?}");
        assert!(!dbg.contains("ghr_new_1"));
    }

    #[test]
    fn rejects_empty_client_id_and_insecure_remote_host() {
        let empty = OAuthAppConfig::github_com("   ", vec!["repo".into()]);
        assert!(empty.validate().is_err());

        let http_remote = OAuthAppConfig {
            client_id: "abc".into(),
            scopes: vec![],
            host_base_url: "http://evil.example".into(),
        };
        assert!(http_remote.validate().is_err());
    }
}
