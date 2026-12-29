use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_github_auth::WebSession;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, COOKIE, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, LOCATION, USER_AGENT};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::LiveError;

pub const DEFAULT_WEB_BASE_URL: &str = "https://github.com";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_WEB_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_BLOB_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_ETAG_ENTRIES: usize = 128;
const MAX_JOB_HANDLE_ENTRIES: usize = 64;

#[derive(Clone)]
pub(crate) struct CachedJobHandle {
    pub steps_endpoint: String,
    pub channel_tokens: Vec<String>,
}

#[derive(Default)]
struct BoundedJobHandleCache {
    entries: HashMap<String, CachedJobHandle>,
    order: VecDeque<String>,
}

impl BoundedJobHandleCache {
    fn get(&self, key: &str) -> Option<CachedJobHandle> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, val: CachedJobHandle) {
        if !self.entries.contains_key(&key) {
            while self.order.len() >= MAX_JOB_HANDLE_ENTRIES {
                if let Some(evict) = self.order.pop_front() {
                    self.entries.remove(&evict);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, val);
    }

    fn remove(&mut self, key: &str) {
        if self.entries.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GetOptions {
    pub json: bool,
    pub xhr: bool,
    pub revalidate: bool,
}

impl Default for GetOptions {
    fn default() -> Self {
        Self {
            json: true,
            xhr: true,
            revalidate: true,
        }
    }
}

impl GetOptions {
    pub fn html_page() -> Self {
        Self {
            json: false,
            xhr: false,
            revalidate: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GetResult {
    pub status: u16,
    pub text: String,
    pub etag: Option<String>,
    pub location: Option<String>,
    pub not_modified: bool,
}

#[derive(Clone)]
struct CacheEntry {
    etag: String,
    text: String,
}

#[derive(Default)]
struct BoundedEtagCache {
    entries: HashMap<String, CacheEntry>,
    order: VecDeque<String>,
}

impl BoundedEtagCache {
    fn get(&self, key: &str) -> Option<CacheEntry> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, entry: CacheEntry) {
        if !self.entries.contains_key(&key) {
            while self.order.len() >= MAX_ETAG_ENTRIES {
                if let Some(evict) = self.order.pop_front() {
                    self.entries.remove(&evict);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, entry);
    }
}

#[derive(Clone)]
pub struct WebHttpClient {
    http: reqwest::Client,
    session: WebSession,
    base_url: String,
    cache: Arc<Mutex<BoundedEtagCache>>,
    job_handles: Arc<Mutex<BoundedJobHandleCache>>,
}

impl WebHttpClient {
    pub fn new(session: WebSession) -> Result<Self, LiveError> {
        Self::with_base_url(session, DEFAULT_WEB_BASE_URL)
    }

    pub fn with_base_url(
        session: WebSession,
        base_url: impl Into<String>,
    ) -> Result<Self, LiveError> {
        let raw = base_url.into();
        let trimmed = raw.trim().trim_end_matches('/');
        if !trimmed.starts_with("https://") && !trimmed.starts_with("http://127.0.0.1") {
            return Err(LiveError::InvalidInput(format!(
                "web base_url must be https:// or local loopback, got {trimmed:?}"
            )));
        }
        // Manual redirect policy prevents leaking github.com cookies to Azure Blob SAS URLs.
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| LiveError::Http(format!("build reqwest client: {e}")))?;

        Ok(Self {
            http,
            session,
            base_url: trimmed.to_owned(),
            cache: Arc::new(Mutex::new(BoundedEtagCache::default())),
            job_handles: Arc::new(Mutex::new(BoundedJobHandleCache::default())),
        })
    }

    pub(crate) fn cached_job_handle(&self, key: &str) -> Option<CachedJobHandle> {
        self.job_handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
    }

    pub(crate) fn store_job_handle(&self, key: String, handle: CachedJobHandle) {
        self.job_handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key, handle);
    }

    pub(crate) fn evict_job_handle(&self, key: &str) {
        self.job_handles
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(key);
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn session(&self) -> &WebSession {
        &self.session
    }

    pub fn resolve_url(&self, path_or_url: &str) -> Result<String, LiveError> {
        if path_or_url.starts_with("https://") || path_or_url.starts_with("http://127.0.0.1") {
            return Ok(path_or_url.to_owned());
        }
        if !path_or_url.starts_with('/') {
            return Err(LiveError::InvalidInput(format!(
                "relative web path must start with '/': {path_or_url:?}"
            )));
        }
        Ok(format!("{}{path_or_url}", self.base_url))
    }

    pub fn is_same_web_origin(&self, target: &str) -> bool {
        target.starts_with('/') || target.starts_with(&self.base_url)
    }

    pub async fn get(&self, path_or_url: &str, opts: GetOptions) -> Result<GetResult, LiveError> {
        let url = self.resolve_url(path_or_url)?;
        let key = cache_key(&url, opts.json);
        let cached = if opts.revalidate {
            self.cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&key)
        } else {
            None
        };

        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(self.session.user_agent())
                .map_err(|e| LiveError::InvalidInput(format!("user-agent: {e}")))?,
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static(if opts.json {
                "application/json"
            } else {
                "text/html,application/xhtml+xml"
            }),
        );
        headers.insert(
            COOKIE,
            HeaderValue::from_str(&self.session.cookie_header())
                .map_err(|e| LiveError::InvalidInput(format!("cookie header: {e}")))?,
        );
        if opts.xhr {
            headers.insert(
                "X-Requested-With",
                HeaderValue::from_static("XMLHttpRequest"),
            );
        }
        if let Some(entry) = &cached
            && let Ok(val) = HeaderValue::from_str(&entry.etag)
        {
            headers.insert(IF_NONE_MATCH, val);
        }

        let resp = self
            .http
            .get(&url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| LiveError::Http(format!("GET {path_or_url}: {e}")))?;

        let status = resp.status();
        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let location = resp
            .headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);

        if status == StatusCode::NOT_MODIFIED
            && let Some(entry) = cached
        {
            return Ok(GetResult {
                status: 304,
                text: entry.text,
                etag: Some(entry.etag),
                location,
                not_modified: true,
            });
        }

        if status.is_redirection()
            && location
                .as_deref()
                .is_some_and(|loc| loc.contains("/login") || loc.contains("/session"))
        {
            return Err(LiveError::SessionExpired);
        }

        let bytes = read_capped(resp, MAX_WEB_BODY_BYTES).await?;
        let text = String::from_utf8_lossy(&bytes).into_owned();

        if status.is_success()
            && let Some(tag) = &etag
        {
            self.cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(
                    key,
                    CacheEntry {
                        etag: tag.clone(),
                        text: text.clone(),
                    },
                );
        }

        Ok(GetResult {
            status: status.as_u16(),
            text,
            etag,
            location,
            not_modified: false,
        })
    }

    pub async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        opts: GetOptions,
    ) -> Result<T, LiveError> {
        let res = self.get(path, opts).await?;
        match res.status {
            200..=299 | 304 => serde_json::from_str(&res.text)
                .map_err(|e| LiveError::Decode(format!("GET {path}: {e}"))),
            401 | 403 => Err(LiveError::SessionExpired),
            404 => {
                // Login-gated web JSON endpoints mask unauthenticated requests as 404.
                if path.contains("/page_data/") || path.contains("/backscroll") {
                    Err(LiveError::SessionExpired)
                } else {
                    Err(LiveError::NotFound(path.to_owned()))
                }
            }
            406 => Err(LiveError::ContractDrift(format!(
                "GET {path} -> 406 Not Acceptable"
            ))),
            429 => Err(LiveError::RateLimited),
            other => Err(LiveError::Http(format!(
                "GET {path} -> {other}: {}",
                res.text.chars().take(160).collect::<String>()
            ))),
        }
    }

    /// Plain GET for signed external blob URLs (Azure Blob SAS); NEVER attaches github.com cookies.
    pub async fn fetch_blob_without_cookies(&self, url: &str) -> Result<String, LiveError> {
        if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
            return Err(LiveError::InvalidInput(format!(
                "unsafe blob URL: {url:?}"
            )));
        }
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| LiveError::Http(format!("GET blob: {e}")))?;
        let status = resp.status();
        let bytes = read_capped(resp, MAX_BLOB_BODY_BYTES).await?;
        if !status.is_success() {
            return Err(LiveError::Http(format!("GET blob -> {status}")));
        }
        let text = String::from_utf8_lossy(&bytes);
        Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned())
    }

    pub(crate) fn raw_client(&self) -> &reqwest::Client {
        &self.http
    }
}

fn cache_key(url: &str, json: bool) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(if json { b"|json" } else { b"|html" });
    hex::encode(hasher.finalize())
}

async fn read_capped(
    mut resp: reqwest::Response,
    limit_bytes: usize,
) -> Result<Vec<u8>, LiveError> {
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| LiveError::Http(format!("read chunk: {e}")))?
    {
        if out.len().saturating_add(chunk.len()) > limit_bytes {
            return Err(LiveError::ResponseTooLarge { limit_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_github_auth::WebCookie;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_session() -> WebSession {
        WebSession::from_cookies(
            vec![WebCookie {
                name: "user_session".into(),
                value: "session_secret_abc".into(),
                domain: "github.com".into(),
                http_only: true,
                expires_unix: None,
            }],
            None,
            1_700_000_000,
        )
        .expect("session")
    }

    #[tokio::test]
    async fn sends_xhr_contract_headers_and_reuses_etag_304() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);

        tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hit = hits_bg.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default()).to_ascii_lowercase();
                assert!(req.contains("x-requested-with: xmlhttprequest"));
                assert!(req.contains("accept: application/json"));
                assert!(req.contains("cookie: user_session=session_secret_abc"));

                let resp = if hit == 0 {
                    let body = r#"{"ok":true}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    assert!(req.contains("if-none-match: \"v1\""));
                    "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client =
            WebHttpClient::with_base_url(test_session(), format!("http://{addr}")).expect("cli");
        let first = client
            .get("/owner/repo/pull/1/page_data/diffstat", GetOptions::default())
            .await
            .expect("first");
        assert_eq!(first.status, 200);
        assert!(!first.not_modified);

        let second = client
            .get("/owner/repo/pull/1/page_data/diffstat", GetOptions::default())
            .await
            .expect("second");
        assert_eq!(second.status, 304);
        assert!(second.not_modified);
        assert_eq!(second.text, r#"{"ok":true}"#);
    }
}
