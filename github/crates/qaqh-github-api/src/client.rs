use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use qaqh_github_auth::OAuthToken;
use qaqh_github_types::{
    JobSummary, PullState, PullSummary, ReleaseSummary, RepoSlug, RepoSummary, StepSummary,
    WorkflowRunSummary, parse_run_conclusion, parse_run_status, validate_full_commit_sha,
    validate_git_branch,
};
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, LOCATION};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::error::ApiError;

pub const DEFAULT_API_BASE_URL: &str = "https://api.github.com";
const API_VERSION_HEADER: &str = "2022-11-28";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const GET_RETRY_DELAY: Duration = Duration::from_millis(350);
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOG_REDIRECTS: usize = 4;
const MAX_ETAG_ENTRIES: usize = 128;
const MAX_ETAG_TOTAL_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
struct CachedJsonEntry {
    etag: String,
    bytes: Vec<u8>,
    headers: HeaderMap,
}

#[derive(Default)]
struct BoundedEtagCache {
    entries: HashMap<String, CachedJsonEntry>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl BoundedEtagCache {
    fn get(&self, key: &str) -> Option<CachedJsonEntry> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, entry: CachedJsonEntry) {
        let entry_bytes = entry.bytes.len();
        if entry_bytes > MAX_ETAG_TOTAL_BYTES {
            return;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes.len());
            self.order.retain(|k| k != &key);
        }
        while self.order.len() >= MAX_ETAG_ENTRIES
            || self.total_bytes.saturating_add(entry_bytes) > MAX_ETAG_TOTAL_BYTES
        {
            let Some(evicted_key) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&evicted_key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(entry_bytes);
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerIdentity {
    pub login: String,
    pub scopes: Vec<String>,
}

#[derive(Clone)]
pub struct GitHubApiClient {
    http: reqwest::Client,
    token: OAuthToken,
    api_base_url: String,
    etag_cache: Arc<Mutex<BoundedEtagCache>>,
}

impl GitHubApiClient {
    pub fn new(token: OAuthToken) -> Result<Self, ApiError> {
        Self::with_base_url(token, DEFAULT_API_BASE_URL)
    }

    pub fn with_base_url(
        token: OAuthToken,
        api_base_url: impl Into<String>,
    ) -> Result<Self, ApiError> {
        let base = api_base_url.into();
        let trimmed = base.trim().trim_end_matches('/');
        if !trimmed.starts_with("https://") && !trimmed.starts_with("http://127.0.0.1") {
            return Err(ApiError::InvalidInput(format!(
                "api_base_url must be https:// or local loopback, got {trimmed:?}"
            )));
        }
        // Manual redirect policy prevents leaking `Authorization` header to Azure Blob/S3 log URLs.
        let http = reqwest::Client::builder()
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .timeout(HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("QAQHarness-GitHub/27.14")
            .build()
            .map_err(|e| ApiError::Http(format!("build reqwest client: {}", format_reqwest_error(&e))))?;

        Ok(Self {
            http,
            token,
            api_base_url: trimmed.to_owned(),
            etag_cache: Arc::new(Mutex::new(BoundedEtagCache::default())),
        })
    }

    pub fn token(&self) -> &OAuthToken {
        &self.token
    }

    fn auth_headers(&self) -> Result<HeaderMap, ApiError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static(API_VERSION_HEADER),
        );
        let auth_val = HeaderValue::from_str(&self.token.authorization_header())
            .map_err(|e| ApiError::InvalidInput(format!("invalid bearer token header: {e}")))?;
        headers.insert(AUTHORIZATION, auth_val);
        Ok(headers)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.api_base_url, path)
    }

    pub(crate) async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<(T, HeaderMap), ApiError> {
        let mut headers_req = self.auth_headers()?;
        let url = self.url(path);
        let cached = self
            .etag_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&url);
        if let Some(entry) = &cached
            && let Ok(val) = HeaderValue::from_str(&entry.etag)
        {
            headers_req.insert(IF_NONE_MATCH, val);
        }

        let resp = match self
            .http
            .get(&url)
            .headers(headers_req.clone())
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(first_err) if is_transient_transport_error(&first_err) => {
                tokio::time::sleep(GET_RETRY_DELAY).await;
                self.http
                    .get(&url)
                    .headers(headers_req)
                    .send()
                    .await
                    .map_err(|e| {
                        ApiError::Http(format!("GET {path}: {}", format_reqwest_error(&e)))
                    })?
            }
            Err(e) => {
                return Err(ApiError::Http(format!(
                    "GET {path}: {}",
                    format_reqwest_error(&e)
                )));
            }
        };

        let status = resp.status();
        let headers = resp.headers().clone();
        if status == StatusCode::NOT_MODIFIED
            && let Some(entry) = cached
        {
            let parsed = serde_json::from_slice(&entry.bytes)
                .map_err(|e| ApiError::Decode(format!("GET {path} (304 cache): {e}")))?;
            return Ok((parsed, entry.headers));
        }

        let bytes = read_capped_bytes(resp, MAX_JSON_BYTES).await?;
        if !status.is_success() {
            return Err(classify_error(status, &headers, &bytes, path));
        }
        let parsed = serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::Decode(format!("GET {path}: {e}")))?;
        if let Some(etag) = headers
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned)
        {
            self.etag_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(
                    url,
                    CachedJsonEntry {
                        etag,
                        bytes,
                        headers: headers.clone(),
                    },
                );
        }
        Ok((parsed, headers))
    }

    pub(crate) async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Value,
    ) -> Result<T, ApiError> {
        let method_label = method.as_str().to_owned();
        let resp = self
            .http
            .request(method, self.url(path))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                ApiError::Http(format!("{method_label} {path}: {}", format_reqwest_error(&e)))
            })?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = read_capped_bytes(resp, MAX_JSON_BYTES).await?;
        if !status.is_success() {
            return Err(classify_error(status, &headers, &bytes, path));
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::Decode(format!("{method_label} {path}: {e}")))
    }

    async fn post_empty(&self, path: &str, body: Option<Value>) -> Result<(), ApiError> {
        let mut req = self
            .http
            .post(self.url(path))
            .headers(self.auth_headers()?);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| ApiError::Http(format!("POST {path}: {}", format_reqwest_error(&e))))?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = read_capped_bytes(resp, MAX_JSON_BYTES).await?;
        if !status.is_success() {
            return Err(classify_error(status, &headers, &bytes, path));
        }
        Ok(())
    }

    pub async fn viewer(&self) -> Result<ViewerIdentity, ApiError> {
        #[derive(Deserialize)]
        struct UserWire {
            login: String,
        }
        let (user, headers): (UserWire, HeaderMap) = self.get_json("/user").await?;
        let scopes = headers
            .get("x-oauth-scopes")
            .and_then(|v| v.to_str().ok())
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Ok(ViewerIdentity {
            login: user.login,
            scopes,
        })
    }

    pub async fn get_repo(&self, slug: &RepoSlug) -> Result<RepoSummary, ApiError> {
        #[derive(Deserialize)]
        struct RepoWire {
            html_url: String,
            default_branch: Option<String>,
            private: Option<bool>,
        }
        let path = format!("/repos/{}/{}", slug.owner(), slug.repo());
        let (wire, _): (RepoWire, _) = self.get_json(&path).await?;
        Ok(RepoSummary {
            slug: slug.clone(),
            html_url: wire.html_url,
            default_branch: wire.default_branch,
            private: wire.private,
        })
    }

    /// Reads a validated read-only `repos/...` REST endpoint as JSON (used by desktop hover cards).
    pub async fn get_repo_endpoint_json(&self, endpoint: &str) -> Result<Value, ApiError> {
        let trimmed = endpoint.trim().trim_start_matches('/');
        if !trimmed.starts_with("repos/")
            || trimmed.contains("..")
            || trimmed.contains(['?', '#', '\\'])
            || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ApiError::InvalidInput(format!(
                "invalid repo endpoint {endpoint:?}"
            )));
        }
        let path = format!("/{trimmed}");
        let (val, _): (Value, _) = self.get_json(&path).await?;
        Ok(val)
    }

    pub async fn find_open_pr_for_branch(
        &self,
        slug: &RepoSlug,
        branch: &str,
    ) -> Result<Option<PullSummary>, ApiError> {
        if !validate_git_branch(branch) {
            return Err(ApiError::InvalidInput(format!("invalid branch {branch:?}")));
        }
        #[derive(Deserialize)]
        struct RefWire {
            #[serde(rename = "ref")]
            ref_name: String,
            sha: Option<String>,
        }
        #[derive(Deserialize)]
        struct UserWire {
            login: String,
        }
        #[derive(Deserialize)]
        struct PullWire {
            number: u64,
            title: String,
            state: String,
            #[serde(default)]
            draft: bool,
            html_url: String,
            head: RefWire,
            base: RefWire,
            user: Option<UserWire>,
        }

        let path = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("state", "open");
            query.append_pair("head", &format!("{}:{branch}", slug.owner()));
            query.append_pair("per_page", "1");
            format!(
                "/repos/{}/{}/pulls?{}",
                slug.owner(),
                slug.repo(),
                query.finish()
            )
        };
        let (items, _): (Vec<PullWire>, _) = self.get_json(&path).await?;
        let Some(first) = items.into_iter().next() else {
            return Ok(None);
        };
        let state = if first.draft {
            PullState::Draft
        } else if first.state.eq_ignore_ascii_case("open") {
            PullState::Open
        } else {
            PullState::Closed
        };
        Ok(Some(PullSummary {
            number: first.number,
            title: first.title,
            state,
            head_ref: first.head.ref_name,
            base_ref: first.base.ref_name,
            head_sha: first.head.sha,
            html_url: first.html_url,
            author: first.user.map(|u| u.login),
            review: None,
        }))
    }

    pub async fn list_workflow_runs(
        &self,
        slug: &RepoSlug,
        branch: Option<&str>,
        head_sha: Option<&str>,
        per_page: u8,
    ) -> Result<Vec<WorkflowRunSummary>, ApiError> {
        let path = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query.append_pair("per_page", &per_page.clamp(1, 50).to_string());
            if let Some(b) = branch {
                if !validate_git_branch(b) {
                    return Err(ApiError::InvalidInput(format!("invalid branch {b:?}")));
                }
                query.append_pair("branch", b);
            }
            if let Some(sha) = head_sha {
                if !validate_full_commit_sha(sha) {
                    return Err(ApiError::InvalidInput(format!(
                        "invalid head_sha {sha:?}: GitHub REST requires a full 40-char (or 64-char) hex commit SHA"
                    )));
                }
                query.append_pair("head_sha", sha);
            }
            format!(
                "/repos/{}/{}/actions/runs?{}",
                slug.owner(),
                slug.repo(),
                query.finish()
            )
        };
        #[derive(Deserialize)]
        struct ActorWire {
            login: String,
        }
        #[derive(Deserialize)]
        struct RunWire {
            id: u64,
            run_number: Option<u64>,
            name: Option<String>,
            display_title: Option<String>,
            status: Option<String>,
            conclusion: Option<String>,
            head_branch: Option<String>,
            head_sha: Option<String>,
            html_url: String,
            actor: Option<ActorWire>,
        }
        #[derive(Deserialize)]
        struct RunsEnvelope {
            workflow_runs: Vec<RunWire>,
        }

        let (envelope, _): (RunsEnvelope, _) = self.get_json(&path).await?;
        Ok(envelope
            .workflow_runs
            .into_iter()
            .map(|r| {
                let wf = r.name.unwrap_or_else(|| format!("Run #{}", r.id));
                let title = r.display_title.unwrap_or_else(|| wf.clone());
                WorkflowRunSummary {
                    id: r.id,
                    run_number: r.run_number,
                    workflow_name: wf,
                    display_title: title,
                    status: r
                        .status
                        .as_deref()
                        .map_or(qaqh_github_types::RunStatus::Unknown, parse_run_status),
                    conclusion: r.conclusion.as_deref().map(parse_run_conclusion),
                    head_branch: r.head_branch,
                    head_sha: r.head_sha,
                    actor: r.actor.map(|a| a.login),
                    html_url: r.html_url,
                    alive_channel: None,
                }
            })
            .collect())
    }

    pub async fn list_run_jobs(
        &self,
        slug: &RepoSlug,
        run_id: u64,
    ) -> Result<Vec<JobSummary>, ApiError> {
        #[derive(Deserialize)]
        struct StepWire {
            name: String,
            status: String,
            conclusion: Option<String>,
            number: u64,
            started_at: Option<String>,
            completed_at: Option<String>,
        }
        #[derive(Deserialize)]
        struct JobWire {
            id: u64,
            name: String,
            status: String,
            conclusion: Option<String>,
            html_url: Option<String>,
            #[serde(default)]
            steps: Vec<StepWire>,
        }
        #[derive(Deserialize)]
        struct JobsEnvelope {
            jobs: Vec<JobWire>,
        }

        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/jobs?per_page=100",
            slug.owner(),
            slug.repo()
        );
        let (envelope, _): (JobsEnvelope, _) = self.get_json(&path).await?;
        Ok(envelope
            .jobs
            .into_iter()
            .map(|j| JobSummary {
                id: j.id,
                name: j.name,
                status: parse_run_status(&j.status),
                conclusion: j.conclusion.as_deref().map(parse_run_conclusion),
                html_url: j.html_url,
                steps: j
                    .steps
                    .into_iter()
                    .map(|s| StepSummary {
                        id: None,
                        number: s.number,
                        name: s.name,
                        status: parse_run_status(&s.status),
                        conclusion: s.conclusion.as_deref().map(parse_run_conclusion),
                        started_at: s.started_at,
                        completed_at: s.completed_at,
                        log_url: None,
                    })
                    .collect(),
            })
            .collect())
    }

    /// Downloads a completed job's plain-text log; strips `Authorization` on cross-host 302 redirect.
    pub async fn get_job_logs(&self, slug: &RepoSlug, job_id: u64) -> Result<String, ApiError> {
        let initial_path = format!(
            "/repos/{}/{}/actions/jobs/{job_id}/logs",
            slug.owner(),
            slug.repo()
        );
        let mut current = self.url(&initial_path);

        for _ in 0..MAX_LOG_REDIRECTS {
            let same_api_host = current.starts_with(&self.api_base_url);
            let mut req = self.http.get(&current);
            if same_api_host {
                req = req.headers(self.auth_headers()?);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| ApiError::Http(format!("GET log: {e}")))?;
            let status = resp.status();
            let headers = resp.headers().clone();

            if status.is_redirection() {
                let loc = headers
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| ApiError::Http("redirect missing Location header".into()))?;
                if !loc.starts_with("https://") && !loc.starts_with("http://127.0.0.1") {
                    return Err(ApiError::InvalidInput(format!(
                        "unsafe log redirect target: {loc:?}"
                    )));
                }
                current = loc.to_owned();
                continue;
            }

            let bytes = read_capped_bytes(resp, MAX_LOG_BYTES).await?;
            if !status.is_success() {
                return Err(classify_error(status, &headers, &bytes, &initial_path));
            }
            let text = String::from_utf8_lossy(&bytes);
            return Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned());
        }

        Err(ApiError::RedirectLimit)
    }

    pub async fn get_release_by_tag(
        &self,
        slug: &RepoSlug,
        tag: &str,
    ) -> Result<ReleaseSummary, ApiError> {
        if tag.trim().is_empty() || tag.contains('/') || tag.contains("..") {
            return Err(ApiError::InvalidInput(format!("invalid release tag {tag:?}")));
        }
        #[derive(Deserialize)]
        struct AuthorWire {
            login: String,
        }
        #[derive(Deserialize)]
        struct ReleaseWire {
            tag_name: String,
            name: Option<String>,
            html_url: String,
            #[serde(default)]
            draft: bool,
            #[serde(default)]
            prerelease: bool,
            author: Option<AuthorWire>,
            published_at: Option<String>,
            body: Option<String>,
        }
        let path = format!("/repos/{}/{}/releases/tags/{tag}", slug.owner(), slug.repo());
        let (wire, _): (ReleaseWire, _) = self.get_json(&path).await?;
        Ok(ReleaseSummary {
            name: wire.name.unwrap_or_else(|| wire.tag_name.clone()),
            tag_name: wire.tag_name,
            html_url: wire.html_url,
            draft: wire.draft,
            prerelease: wire.prerelease,
            author: wire.author.map(|a| a.login),
            published_at: wire.published_at,
            body: wire.body,
        })
    }

    pub async fn rerun_workflow_run(&self, slug: &RepoSlug, run_id: u64) -> Result<(), ApiError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/rerun",
            slug.owner(),
            slug.repo()
        );
        self.post_empty(&path, None).await
    }

    pub async fn rerun_failed_jobs(&self, slug: &RepoSlug, run_id: u64) -> Result<(), ApiError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/rerun-failed-jobs",
            slug.owner(),
            slug.repo()
        );
        self.post_empty(&path, None).await
    }

    pub async fn cancel_workflow_run(&self, slug: &RepoSlug, run_id: u64) -> Result<(), ApiError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/cancel",
            slug.owner(),
            slug.repo()
        );
        self.post_empty(&path, None).await
    }

    pub async fn dispatch_workflow(
        &self,
        slug: &RepoSlug,
        workflow_id_or_file: &str,
        git_ref: &str,
        inputs: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        if workflow_id_or_file.trim().is_empty()
            || workflow_id_or_file.contains('/')
            || workflow_id_or_file.contains("..")
        {
            return Err(ApiError::InvalidInput(format!(
                "invalid workflow identifier {workflow_id_or_file:?}"
            )));
        }
        if !validate_git_branch(git_ref) {
            return Err(ApiError::InvalidInput(format!("invalid ref {git_ref:?}")));
        }
        let path = format!(
            "/repos/{}/{}/actions/workflows/{workflow_id_or_file}/dispatches",
            slug.owner(),
            slug.repo()
        );
        let payload = if inputs.is_empty() {
            json!({ "ref": git_ref })
        } else {
            json!({ "ref": git_ref, "inputs": inputs })
        };
        self.post_empty(&path, Some(payload)).await
    }

    pub async fn create_issue_comment(
        &self,
        slug: &RepoSlug,
        issue_or_pr_number: u64,
        body: &str,
    ) -> Result<String, ApiError> {
        if issue_or_pr_number == 0 || body.trim().is_empty() {
            return Err(ApiError::InvalidInput(
                "issue number must be > 0 and comment body must not be empty".into(),
            ));
        }
        #[derive(Deserialize)]
        struct CommentWire {
            html_url: String,
        }
        let path = format!(
            "/repos/{}/{}/issues/{issue_or_pr_number}/comments",
            slug.owner(),
            slug.repo()
        );
        let wire: CommentWire = self
            .send_json(reqwest::Method::POST, &path, json!({ "body": body }))
            .await?;
        Ok(wire.html_url)
    }
}

fn is_transient_transport_error(err: &reqwest::Error) -> bool {
    err.is_connect() || err.is_timeout() || err.is_request()
}

fn format_reqwest_error(err: &reqwest::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut current: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(err);
    for _ in 0..5 {
        let Some(src) = current else {
            break;
        };
        let text = src.to_string();
        if !text.is_empty() && !parts.iter().any(|p| p == &text) {
            parts.push(text);
        }
        current = src.source();
    }
    parts.join(" -> ")
}

async fn read_capped_bytes(
    mut resp: reqwest::Response,
    limit_bytes: usize,
) -> Result<Vec<u8>, ApiError> {
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ApiError::Http(format!("read response body: {}", format_reqwest_error(&e))))?
    {
        if out.len().saturating_add(chunk.len()) > limit_bytes {
            return Err(ApiError::ResponseTooLarge { limit_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn classify_error(status: StatusCode, headers: &HeaderMap, body: &[u8], path: &str) -> ApiError {
    if status == StatusCode::UNAUTHORIZED {
        return ApiError::Unauthorized;
    }
    if status == StatusCode::NOT_FOUND {
        return ApiError::NotFound(path.to_owned());
    }
    let remaining = headers
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let reset_unix = headers
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok());
    if status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN && remaining == Some(0))
    {
        return ApiError::RateLimited {
            remaining: remaining.unwrap_or(0),
            reset_unix,
        };
    }
    let snippet: String = String::from_utf8_lossy(body)
        .chars()
        .take(240)
        .collect();
    if status == StatusCode::FORBIDDEN {
        return ApiError::Forbidden(snippet);
    }
    ApiError::Http(format!("{path} -> {status}: {snippet}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_token() -> OAuthToken {
        OAuthToken::new(
            "gho_unit_test_secret".into(),
            "bearer".into(),
            vec!["repo".into()],
            1_700_000_000,
            Some("QAQTam".into()),
        )
        .expect("token")
    }

    #[tokio::test]
    async fn log_redirect_strips_authorization_header_for_external_blob() {
        let blob_listener = TcpListener::bind("127.0.0.1:0").await.expect("blob bind");
        let blob_addr = blob_listener.local_addr().expect("blob addr");
        let blob_saw_auth = Arc::new(Mutex::new(false));
        let blob_flag = Arc::clone(&blob_saw_auth);

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = blob_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                if req.to_ascii_lowercase().contains("authorization:") {
                    *blob_flag.lock().expect("lock") = true;
                }
                let body = "\u{feff}2026-12-29T00:00:00Z build ok\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let api_listener = TcpListener::bind("127.0.0.1:0").await.expect("api bind");
        let api_addr = api_listener.local_addr().expect("api addr");
        let blob_url = format!("http://{blob_addr}/step-log.txt?sig=sas");
        let api_saw_auth = Arc::new(Mutex::new(false));
        let api_flag = Arc::clone(&api_saw_auth);

        tokio::spawn(async move {
            if let Ok((mut sock, _)) = api_listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                if req.contains("Bearer gho_unit_test_secret") {
                    *api_flag.lock().expect("lock") = true;
                }
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {blob_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client =
            GitHubApiClient::with_base_url(test_token(), format!("http://{api_addr}")).expect("cli");
        let slug = RepoSlug::parse("QAQTam/QAQHarness").expect("slug");
        let log = client.get_job_logs(&slug, 161838255856).await.expect("logs");
        assert_eq!(log, "2026-12-29T00:00:00Z build ok\n");
        assert!(*api_saw_auth.lock().expect("lock"));
        assert!(
            !*blob_saw_auth.lock().expect("lock"),
            "Authorization header must NEVER be sent to redirected blob host"
        );
    }

    #[tokio::test]
    async fn parses_runs_and_classifies_rate_limits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            for idx in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let resp = if idx == 0 {
                    let body = r#"{"workflow_runs":[{"id":52327581743,"run_number":47,"name":"Release","display_title":"v27.12.0","status":"in_progress","conclusion":null,"head_branch":"main","head_sha":"79678f39","html_url":"https://github.com/QAQTam/QAQHarness/actions/runs/52327581743","actor":{"login":"QAQTam"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1800000000\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let full_sha = "79678f390123456789abcdef0123456789abcdef";
        let client =
            GitHubApiClient::with_base_url(test_token(), format!("http://{addr}")).expect("cli");
        let slug = RepoSlug::parse("QAQTam/QAQHarness").expect("slug");
        assert!(matches!(
            client
                .list_workflow_runs(&slug, None, Some("79678f39"), 10)
                .await,
            Err(ApiError::InvalidInput(_))
        ));
        let runs = client
            .list_workflow_runs(&slug, Some("main"), Some(full_sha), 10)
            .await
            .expect("runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, 52327581743);
        assert_eq!(runs[0].status, qaqh_github_types::RunStatus::InProgress);

        let err = client
            .list_workflow_runs(&slug, None, None, 10)
            .await
            .expect_err("rate limited");
        assert!(matches!(
            err,
            ApiError::RateLimited {
                remaining: 0,
                reset_unix: Some(1_800_000_000)
            }
        ));
    }

    #[tokio::test]
    async fn reuses_etag_304_without_redownloading_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");

        tokio::spawn(async move {
            for idx in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or_default())
                    .to_ascii_lowercase();
                let resp = if idx == 0 {
                    let body = r#"{"workflow_runs":[{"id":888,"run_number":2,"name":"CI","display_title":"cached","status":"in_progress","conclusion":null,"head_branch":"main","head_sha":"79678f39","html_url":"https://github.com/QAQTam/QAQHarness/actions/runs/888","actor":{"login":"QAQTam"}}]}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nETag: W/\"runs-v1\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    assert!(
                        req.contains("if-none-match: w/\"runs-v1\""),
                        "expected If-None-Match header on second poll, got: {req}"
                    );
                    "HTTP/1.1 304 Not Modified\r\nETag: W/\"runs-v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let full_sha = "79678f390123456789abcdef0123456789abcdef";
        let client =
            GitHubApiClient::with_base_url(test_token(), format!("http://{addr}")).expect("cli");
        let slug = RepoSlug::parse("QAQTam/QAQHarness").expect("slug");
        let first = client
            .list_workflow_runs(&slug, None, Some(full_sha), 10)
            .await
            .expect("first");
        let second = client
            .list_workflow_runs(&slug, None, Some(full_sha), 10)
            .await
            .expect("second via 304");
        assert_eq!(first, second);
        assert_eq!(second[0].id, 888);
    }
}
