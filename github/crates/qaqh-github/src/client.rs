use std::sync::{Arc, Mutex};
use std::sync::atomic::AtomicBool;

use qaqh_github_api::{DEFAULT_API_BASE_URL, GitHubApiClient};
use qaqh_github_auth::{
    CdpLoginConfig, CredentialStore, DeviceCodeResponse, DeviceFlowClient, OAuthAppConfig,
    OAuthToken, WebSession, capture_github_web_session_via_cdp,
};
use qaqh_github_live::{
    DEFAULT_WEB_BASE_URL, HybridJobTailer, TailConfig, WebHttpClient, pull_status_checks,
};
use qaqh_github_types::{
    AuthSnapshot, CheckSummary, DegradationNotice, LiveEvent, RepoSlug,
};
use tokio::sync::mpsc;

use crate::error::GitHubError;

#[derive(Debug, Clone)]
pub struct GitHubClientConfig {
    pub oauth_app: Option<OAuthAppConfig>,
    pub api_base_url: String,
    pub web_base_url: String,
}

impl Default for GitHubClientConfig {
    fn default() -> Self {
        Self {
            oauth_app: None,
            api_base_url: DEFAULT_API_BASE_URL.to_owned(),
            web_base_url: DEFAULT_WEB_BASE_URL.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSource {
    WebLive,
    OfficialRest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecksReport {
    pub source: DataSource,
    pub checks: Vec<CheckSummary>,
    pub degradation: Option<DegradationNotice>,
}

#[derive(Default)]
struct ClientPools {
    api: Option<GitHubApiClient>,
    live: Option<WebHttpClient>,
}

/// Shared façade consumed on demand by `core/` (OAuth/MCP/Agent) and `desktop/` (UI/Live CI).
#[derive(Clone)]
pub struct GitHubClient {
    store: Arc<dyn CredentialStore>,
    config: GitHubClientConfig,
    pools: Arc<Mutex<ClientPools>>,
}

impl GitHubClient {
    pub fn new(store: Arc<dyn CredentialStore>, config: GitHubClientConfig) -> Self {
        Self {
            store,
            config,
            pools: Arc::new(Mutex::new(ClientPools::default())),
        }
    }

    fn clear_pools(&self) {
        let mut guard = self.pools.lock().unwrap_or_else(|p| p.into_inner());
        guard.api = None;
        guard.live = None;
    }

    pub fn auth_snapshot(&self) -> Result<AuthSnapshot, GitHubError> {
        Ok(self.store.load()?.snapshot())
    }

    /// Returns the stored OAuth Bearer token for downstream consumers (e.g., `core/qaqh-mcp`).
    pub fn oauth_token(&self) -> Result<OAuthToken, GitHubError> {
        self.store
            .load()?
            .oauth
            .ok_or(GitHubError::OAuthRequired)
    }

    /// Returns a valid OAuth token, refreshing via `refresh_token` if expired and failing closed otherwise.
    pub async fn oauth_token_refreshed(&self) -> Result<OAuthToken, GitHubError> {
        const EXPIRY_SKEW_SECS: i64 = 60;
        let token = self.oauth_token()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if !token.is_expired_at(now, EXPIRY_SKEW_SECS) {
            return Ok(token);
        }
        let refresh = token
            .refresh_token()
            .ok_or(GitHubError::OAuthExpired)?;
        let cfg = self
            .config
            .oauth_app
            .as_ref()
            .ok_or(GitHubError::OAuthExpired)?;
        let flow = DeviceFlowClient::new()?;
        let mut refreshed = flow
            .refresh_access_token(cfg, refresh)
            .await
            .map_err(|_| GitHubError::OAuthExpired)?;
        if refreshed.login().is_none() {
            refreshed = refreshed.with_login(token.login().map(ToOwned::to_owned));
        }
        self.store.save_oauth(refreshed.clone())?;
        self.pools.lock().unwrap_or_else(|p| p.into_inner()).api = None;
        Ok(refreshed)
    }

    pub fn save_web_session(&self, session: WebSession) -> Result<(), GitHubError> {
        self.store.save_web_session(session)?;
        self.pools.lock().unwrap_or_else(|p| p.into_inner()).live = None;
        Ok(())
    }

    /// Launches a short-lived local Edge/Chrome window via CDP, captures GitHub `user_session`,
    /// encrypts & saves it into the unified credential store, and returns the updated snapshot.
    pub async fn capture_web_session_via_cdp(
        &self,
        cfg: &CdpLoginConfig,
        cancel: &AtomicBool,
    ) -> Result<AuthSnapshot, GitHubError> {
        let session = capture_github_web_session_via_cdp(cfg, cancel).await?;
        self.store.save_web_session(session)?;
        self.pools.lock().unwrap_or_else(|p| p.into_inner()).live = None;
        self.auth_snapshot()
    }

    pub fn clear_all_credentials(&self) -> Result<(), GitHubError> {
        self.store.clear()?;
        self.clear_pools();
        Ok(())
    }

    pub async fn start_oauth_device_flow(&self) -> Result<DeviceCodeResponse, GitHubError> {
        let cfg = self
            .config
            .oauth_app
            .as_ref()
            .ok_or(GitHubError::OAuthAppNotConfigured)?;
        let flow = DeviceFlowClient::new()?;
        Ok(flow.start_device_flow(cfg).await?)
    }

    /// Completes OAuth Device Flow, enriches with `GET /user` login + scopes, and persists securely.
    pub async fn finish_oauth_device_flow(
        &self,
        device: &DeviceCodeResponse,
        cancel: &AtomicBool,
    ) -> Result<AuthSnapshot, GitHubError> {
        let cfg = self
            .config
            .oauth_app
            .as_ref()
            .ok_or(GitHubError::OAuthAppNotConfigured)?;
        let flow = DeviceFlowClient::new()?;
        let mut token = flow.poll_until_authorized(cfg, device, cancel).await?;
        let api = GitHubApiClient::with_base_url(token.clone(), self.config.api_base_url.clone())?;
        if let Ok(viewer) = api.viewer().await {
            token = token.with_login(Some(viewer.login));
        }
        self.store.save_oauth(token)?;
        self.pools.lock().unwrap_or_else(|p| p.into_inner()).api = None;
        self.auth_snapshot()
    }

    pub fn api_client(&self) -> Result<GitHubApiClient, GitHubError> {
        let token = self.oauth_token()?;
        let mut guard = self.pools.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cached) = &guard.api
            && cached.token() == &token
        {
            return Ok(cached.clone());
        }
        let fresh = GitHubApiClient::with_base_url(token, self.config.api_base_url.clone())?;
        guard.api = Some(fresh.clone());
        Ok(fresh)
    }

    /// Returns a REST API client backed by a refreshed OAuth token when expiring/expired.
    pub async fn api_client_refreshed(&self) -> Result<GitHubApiClient, GitHubError> {
        let token = self.oauth_token_refreshed().await?;
        let mut guard = self.pools.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cached) = &guard.api
            && cached.token() == &token
        {
            return Ok(cached.clone());
        }
        let fresh = GitHubApiClient::with_base_url(token, self.config.api_base_url.clone())?;
        guard.api = Some(fresh.clone());
        Ok(fresh)
    }

    pub fn live_client(&self) -> Result<WebHttpClient, GitHubError> {
        let session = self
            .store
            .load()?
            .web
            .ok_or(GitHubError::WebSessionRequired)?;
        let mut guard = self.pools.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cached) = &guard.live
            && cached.session() == &session
        {
            return Ok(cached.clone());
        }
        let fresh = WebHttpClient::with_base_url(session, self.config.web_base_url.clone())?;
        guard.live = Some(fresh.clone());
        Ok(fresh)
    }

    /// Prefers `page_data/status_checks` (carries `isRequired`), degrades explicitly to official REST on drift/expiry.
    pub async fn fetch_pr_checks_with_fallback(
        &self,
        slug: &RepoSlug,
        pr_number: u64,
        head_sha: Option<&str>,
    ) -> Result<ChecksReport, GitHubError> {
        let mut degradation = None;
        if let Ok(live) = self.live_client() {
            match pull_status_checks(&live, slug, pr_number).await {
                Ok(snap) => {
                    return Ok(ChecksReport {
                        source: DataSource::WebLive,
                        checks: snap.checks,
                        degradation: None,
                    });
                }
                Err(err) if err.should_degrade_to_rest() => {
                    degradation = Some(DegradationNotice {
                        source: "page_data/status_checks".into(),
                        reason: err.to_string(),
                    });
                }
                Err(err) => return Err(GitHubError::Live(err)),
            }
        }

        let api = self.api_client()?;
        let runs = api.list_workflow_runs(slug, None, head_sha, 20).await?;
        let checks = runs
            .into_iter()
            .map(|run| CheckSummary {
                display_name: run.workflow_name,
                state_label: format!("{:?}", run.status),
                status: run.status,
                conclusion: run.conclusion,
                is_required: None,
                check_run_id: None,
                run_id: Some(run.id),
                target_url: Some(run.html_url),
                duration_secs: None,
                additional_context: Some(run.display_title),
            })
            .collect();

        Ok(ChecksReport {
            source: DataSource::OfficialRest,
            checks,
            degradation,
        })
    }

    pub async fn tail_job_live(
        &self,
        slug: &RepoSlug,
        run_id: u64,
        job_id: Option<u64>,
        cfg: TailConfig,
        tx: mpsc::Sender<LiveEvent>,
    ) -> Result<(), GitHubError> {
        let live = self.live_client()?;
        let tailer = HybridJobTailer::new(live);
        tailer.run(slug, run_id, job_id, cfg, tx).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::{MemoryCredentialStore, StoredCredentials, WebCookie};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn degrades_explicitly_from_expired_web_session_to_official_rest() {
        // Mock web server responds 404 (masked unauthenticated) to trigger explicit degradation.
        let web_listener = TcpListener::bind("127.0.0.1:0").await.expect("web bind");
        let web_addr = web_listener.local_addr().expect("web addr");
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = web_listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"error":"Not Found"}"#;
                let resp = format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let api_listener = TcpListener::bind("127.0.0.1:0").await.expect("api bind");
        let api_addr = api_listener.local_addr().expect("api addr");
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = api_listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"workflow_runs":[{"id":999,"run_number":1,"name":"CI","display_title":"test","status":"completed","conclusion":"success","head_branch":"main","head_sha":"79678f39","html_url":"https://github.com/QAQTam/QAQHarness/actions/runs/999","actor":{"login":"QAQTam"}}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let token = OAuthToken::new(
            "gho_fallback_ok".into(),
            "bearer".into(),
            vec!["repo".into()],
            1_700_000_000,
            Some("QAQTam".into()),
        )
        .expect("token");
        let session = WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "expired_cookie".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session");
        let store = Arc::new(MemoryCredentialStore::new(StoredCredentials {
            oauth: Some(token),
            web: Some(session),
        }));

        let client = GitHubClient::new(
            store,
            GitHubClientConfig {
                oauth_app: None,
                api_base_url: format!("http://{api_addr}"),
                web_base_url: format!("http://{web_addr}"),
            },
        );
        let slug = RepoSlug::parse("QAQTam/QAQHarness").expect("slug");
        let report = client
            .fetch_pr_checks_with_fallback(
                &slug,
                1,
                Some("79678f390123456789abcdef0123456789abcdef"),
            )
            .await
            .expect("degraded fallback");
        assert_eq!(report.source, DataSource::OfficialRest);
        assert!(report.degradation.is_some());
        assert_eq!(report.checks.len(), 1);
        assert_eq!(report.checks[0].run_id, Some(999));
    }

    #[tokio::test]
    async fn oauth_token_refreshed_rotates_expired_token_and_fails_closed_without_refresh() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // 1) 过期且无 refresh_token -> Fail-Closed OAuthExpired
        let no_rt = OAuthToken::new(
            "gho_old".into(),
            "bearer".into(),
            vec!["repo".into()],
            now - 7200,
            Some("octocat".into()),
        )
        .unwrap()
        .with_expiry(Some(now - 10), None, None);
        let store_no_rt = Arc::new(MemoryCredentialStore::new(StoredCredentials {
            oauth: Some(no_rt),
            web: None,
        }));
        let client_no_rt = GitHubClient::new(store_no_rt, GitHubClientConfig::default());
        assert!(matches!(
            client_no_rt.oauth_token_refreshed().await,
            Err(GitHubError::OAuthExpired)
        ));

        // 2) 过期且有 refresh_token -> 调mock /login/oauth/access_token 刷新并落盘保留 login
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"access_token":"ghu_rotated","token_type":"bearer","scope":"repo","expires_in":28800,"refresh_token":"ghr_next","refresh_token_expires_in":15811200}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });

        let expired = OAuthToken::new(
            "gho_old".into(),
            "bearer".into(),
            vec!["repo".into()],
            now - 7200,
            Some("octocat".into()),
        )
        .unwrap()
        .with_expiry(Some(now - 10), Some("ghr_old".into()), None);
        let store = Arc::new(MemoryCredentialStore::new(StoredCredentials {
            oauth: Some(expired),
            web: None,
        }));
        let client = GitHubClient::new(
            store.clone(),
            GitHubClientConfig {
                oauth_app: Some(OAuthAppConfig {
                    client_id: "Iv1.testclient".into(),
                    host_base_url: format!("http://{addr}"),
                    scopes: vec!["repo".into()],
                }),
                ..GitHubClientConfig::default()
            },
        );
        let fresh = client.oauth_token_refreshed().await.unwrap();
        assert_eq!(fresh.access_token(), "ghu_rotated");
        assert_eq!(fresh.refresh_token(), Some("ghr_next"));
        assert_eq!(fresh.login(), Some("octocat"));
        assert_eq!(store.load().unwrap().oauth.unwrap().access_token(), "ghu_rotated");
    }
}
